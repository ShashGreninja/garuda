// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {Ownable2Step} from "@openzeppelin/contracts/access/Ownable2Step.sol";
import {Pausable} from "@openzeppelin/contracts/utils/Pausable.sol";
import {ReentrancyGuard} from "@openzeppelin/contracts/utils/ReentrancyGuard.sol";

import {RecurringDelegate} from "./RecurringDelegate.sol";

/// @title RecurringPayments
/// @notice One contract that holds every recurring payment ("plan").
///
/// Flow:
///   1. The payee (an organisation) proposes a plan: payer, token, amount, interval in days, first due day.
///   2. The payer accepts it and picks how the money moves:
///        - BatchPayer:    the payer approved this contract on the token once; the contract pulls with transferFrom.
///        - Delegated7702: the payer's EOA is delegated (EIP-7702) to `delegate`; the contract asks the
///                         payer's own account to pay. No approval needed, and native ETH works.
///   3. Anyone (our bot or the policy engine) calls `processDue` in chunks. It only reads calendar days
///      that have arrived, so it never loops over every plan.
///
/// Time is counted in whole UTC days: day = block.timestamp / 1 days. A plan is due from 00:00 UTC of its day.
contract RecurringPayments is Ownable2Step, Pausable, ReentrancyGuard {
    // ------------------------------------------------------------------
    // Types
    // ------------------------------------------------------------------

    enum Mode {
        Unset,
        BatchPayer,
        Delegated7702
    }

    enum Status {
        None,
        Proposed,
        Active,
        Paused,
        Failed,
        Cancelled
    }

    struct Plan {
        address payer;
        address payee;
        address token; // NATIVE (address(0)) means ETH
        uint128 amount;
        uint16 intervalDays;
        uint32 periodDay; // the billing day the next charge is for
        uint32 scheduledDay; // calendar day holding this plan's live entry; 0 = not scheduled
        uint8 failCount;
        Mode mode;
        Status status;
    }

    // ------------------------------------------------------------------
    // Constants
    // ------------------------------------------------------------------

    address public constant NATIVE = address(0);
    uint16 public constant MIN_INTERVAL_DAYS = 1;
    uint16 public constant MAX_INTERVAL_DAYS = 365;
    uint32 public constant MAX_FIRST_DUE_AHEAD_DAYS = 365;
    /// A failed charge is retried the next day, up to this many times, then waits for the payer to resume.
    uint8 public constant MAX_RETRIES = 3;
    /// Upper bound on calendar entries visited per `processDue` call, so a call can't run out of gas.
    uint256 public constant MAX_CHUNK = 50;
    /// Upper bound on empty days the cursor may skip per call.
    uint256 public constant MAX_DAYS_PER_CALL = 366;
    /// Gas given to each token or delegate call. A misbehaving callee can burn at most this much.
    uint256 public constant TRANSFER_GAS = 200_000;

    // ------------------------------------------------------------------
    // Storage
    // ------------------------------------------------------------------

    /// The only ERC-20 this contract accepts.
    IERC20 public immutable token;
    /// The EIP-7702 delegate code payers point their EOA at for Delegated7702 mode.
    RecurringDelegate public immutable delegate;
    /// EXTCODEHASH of an EOA delegated to `delegate`: keccak256(0xef0100 ++ delegate).
    bytes32 public immutable delegationCodeHash;

    /// Maximum amount for one payment, per token (NATIVE for ETH). 0 disables that token.
    mapping(address => uint128) public maxAmount;

    mapping(uint256 => Plan) private _plans;
    /// day => plan ids due that day. Entries can be stale; `Plan.scheduledDay` says which one is live.
    mapping(uint32 => uint256[]) private _calendar;

    uint256 public nextPlanId = 1;
    /// Where processing stopped: the day being worked on and the position inside that day's list.
    uint32 public cursorDay;
    uint256 public cursorIndex;

    // ------------------------------------------------------------------
    // Events
    // ------------------------------------------------------------------

    event PlanProposed(
        uint256 indexed id,
        address indexed payer,
        address indexed payee,
        address token,
        uint128 amount,
        uint16 intervalDays,
        uint32 firstDueDay
    );
    event PlanAccepted(uint256 indexed id, Mode mode, uint32 firstChargeDay);
    event PlanModeChanged(uint256 indexed id, Mode mode);
    event PlanPaused(uint256 indexed id);
    event PlanResumed(uint256 indexed id, uint32 nextChargeDay);
    event PlanCancelled(uint256 indexed id, address indexed by);
    event PaymentCollected(
        uint256 indexed id,
        address indexed payer,
        address indexed payee,
        address token,
        uint128 amount,
        uint32 periodDay
    );
    /// retryDay == 0 means no more automatic retries; the payer must resume the plan.
    event PaymentFailed(uint256 indexed id, uint32 periodDay, uint8 failCount, uint32 retryDay);
    event MaxAmountSet(address indexed token, uint128 maxAmount);

    // ------------------------------------------------------------------
    // Errors
    // ------------------------------------------------------------------

    error NotPayer();
    error NotPayerOrPayee();
    error BadStatus(Status status);
    error BadPayer();
    error BadToken();
    error BadAmount();
    error BadInterval();
    error BadFirstDueDay();
    error BadMode();
    error NativeNeeds7702();
    error InsufficientGas();
    error RenounceDisabled();

    // ------------------------------------------------------------------
    // Setup and admin
    // ------------------------------------------------------------------

    constructor(IERC20 token_, uint128 maxTokenAmount, uint128 maxNativeAmount, address owner_) Ownable(owner_) {
        if (address(token_) == address(0) || address(token_).code.length == 0) revert BadToken();
        token = token_;

        RecurringDelegate d = new RecurringDelegate(address(this));
        delegate = d;
        delegationCodeHash = keccak256(abi.encodePacked(bytes3(0xef0100), address(d)));

        maxAmount[address(token_)] = maxTokenAmount;
        maxAmount[NATIVE] = maxNativeAmount;
        emit MaxAmountSet(address(token_), maxTokenAmount);
        emit MaxAmountSet(NATIVE, maxNativeAmount);

        cursorDay = _today();
    }

    function setMaxAmount(address token_, uint128 max) external onlyOwner {
        _checkToken(token_);
        maxAmount[token_] = max;
        emit MaxAmountSet(token_, max);
    }

    /// Emergency stop: no proposals, acceptances, resumes or charges. Payers can still pause or cancel.
    function pauseAll() external onlyOwner {
        _pause();
    }

    function unpauseAll() external onlyOwner {
        _unpause();
    }

    /// Disabled so the contract can never be left paused with nobody able to unpause it.
    function renounceOwnership() public pure override {
        revert RenounceDisabled();
    }

    // ------------------------------------------------------------------
    // Plan lifecycle
    // ------------------------------------------------------------------

    /// @notice Called by the payee. Terms can never be edited afterwards; to change them, propose a new plan.
    /// @param firstDueDay UTC day number (timestamp / 86400) of the first charge, today or later.
    function propose(address payer, address token_, uint128 amount, uint16 intervalDays, uint32 firstDueDay)
        external
        whenNotPaused
        nonReentrant
        returns (uint256 id)
    {
        if (payer == address(0) || payer == msg.sender) revert BadPayer();
        _checkToken(token_);
        if (amount == 0 || amount > maxAmount[token_]) revert BadAmount();
        if (intervalDays < MIN_INTERVAL_DAYS || intervalDays > MAX_INTERVAL_DAYS) revert BadInterval();
        uint32 today_ = _today();
        if (firstDueDay < today_ || firstDueDay > today_ + MAX_FIRST_DUE_AHEAD_DAYS) revert BadFirstDueDay();

        id = nextPlanId++;
        Plan storage p = _plans[id];
        p.payer = payer;
        p.payee = msg.sender;
        p.token = token_;
        p.amount = amount;
        p.intervalDays = intervalDays;
        p.periodDay = firstDueDay;
        p.status = Status.Proposed; // mode stays Unset until the payer accepts
        emit PlanProposed(id, payer, msg.sender, token_, amount, intervalDays, firstDueDay);
    }

    /// @notice Called by the payer. Nothing is ever charged before this.
    function accept(uint256 id, Mode mode) external whenNotPaused nonReentrant {
        Plan storage p = _plans[id];
        if (msg.sender != p.payer) revert NotPayer();
        if (p.status != Status.Proposed) revert BadStatus(p.status);
        _checkMode(p.token, mode);

        uint32 today_ = _today();
        uint32 first = p.periodDay < today_ ? today_ : p.periodDay;
        p.mode = mode;
        p.periodDay = first;
        p.status = Status.Active;
        _schedule(id, p, first);
        emit PlanAccepted(id, mode, first);
    }

    /// @notice The payer switches between BatchPayer and Delegated7702.
    function setMode(uint256 id, Mode mode) external nonReentrant {
        Plan storage p = _plans[id];
        if (msg.sender != p.payer) revert NotPayer();
        Status s = p.status;
        if (s != Status.Active && s != Status.Paused && s != Status.Failed) revert BadStatus(s);
        _checkMode(p.token, mode);
        p.mode = mode;
        emit PlanModeChanged(id, mode);
    }

    function pausePlan(uint256 id) external nonReentrant {
        Plan storage p = _plans[id];
        if (msg.sender != p.payer) revert NotPayer();
        Status s = p.status;
        if (s != Status.Active && s != Status.Failed) revert BadStatus(s);
        p.status = Status.Paused;
        p.scheduledDay = 0; // its calendar entry becomes stale and is skipped
        emit PlanPaused(id);
    }

    /// @notice Restarts a paused or failed plan. Missed periods are not charged; the next charge is the
    /// first billing day on the plan's original rhythm that is today or later.
    function resumePlan(uint256 id) external whenNotPaused nonReentrant {
        Plan storage p = _plans[id];
        if (msg.sender != p.payer) revert NotPayer();
        Status s = p.status;
        if (s != Status.Paused && s != Status.Failed) revert BadStatus(s);

        uint32 next = _firstPeriodAtOrAfter(p.periodDay, p.intervalDays, _today());
        p.periodDay = next;
        p.failCount = 0;
        p.status = Status.Active;
        _schedule(id, p, next);
        emit PlanResumed(id, next);
    }

    /// @notice Payer or payee can cancel at any time, even while the contract is paused. Final.
    function cancelPlan(uint256 id) external nonReentrant {
        Plan storage p = _plans[id];
        if (msg.sender != p.payer && msg.sender != p.payee) revert NotPayerOrPayee();
        Status s = p.status;
        if (s == Status.None || s == Status.Cancelled) revert BadStatus(s);
        p.status = Status.Cancelled;
        p.scheduledDay = 0;
        emit PlanCancelled(id, msg.sender);
    }

    // ------------------------------------------------------------------
    // Processing
    // ------------------------------------------------------------------

    /// @notice Processes up to `maxCount` calendar entries that are due (0 or anything above MAX_CHUNK means
    /// MAX_CHUNK). Call again while `more` is true. Anyone can call it: it only ever charges what is due.
    /// @return attempted Charges attempted (successful or failed) in this call.
    /// @return more True if due work remains.
    function processDue(uint256 maxCount) external whenNotPaused nonReentrant returns (uint256 attempted, bool more) {
        if (maxCount == 0 || maxCount > MAX_CHUNK) maxCount = MAX_CHUNK;
        uint32 today_ = _today();
        uint32 day = cursorDay;
        uint256 idx = cursorIndex;
        uint256 visited;
        uint256 daysAdvanced;

        while (true) {
            uint256[] storage bucket = _calendar[day];
            if (idx < bucket.length) {
                if (visited == maxCount) break;
                uint256 id = bucket[idx];
                unchecked {
                    ++idx;
                    ++visited;
                }
                if (_collect(id, day, today_)) ++attempted;
            } else if (day < today_ && daysAdvanced < MAX_DAYS_PER_CALL) {
                unchecked {
                    ++day;
                    ++daysAdvanced;
                }
                idx = 0;
            } else {
                break;
            }
        }

        cursorDay = day;
        cursorIndex = idx;
        more = _hasWork(day, idx, today_);
    }

    /// @notice Cheap check for the bot: is there anything to process right now?
    function pendingWork() external view returns (bool) {
        if (paused()) return false;
        return _hasWork(cursorDay, cursorIndex, _today());
    }

    // ------------------------------------------------------------------
    // Views
    // ------------------------------------------------------------------

    function getPlan(uint256 id) external view returns (Plan memory) {
        return _plans[id];
    }

    function calendarSize(uint32 day) external view returns (uint256) {
        return _calendar[day].length;
    }

    function today() external view returns (uint32) {
        return _today();
    }

    // ------------------------------------------------------------------
    // Internals
    // ------------------------------------------------------------------

    /// Charges one plan if its calendar entry is live. Returns true if a charge was attempted.
    function _collect(uint256 id, uint32 day, uint32 today_) private returns (bool) {
        Plan storage p = _plans[id];
        // Stale entry: the plan was paused, cancelled, resumed or already charged and moved elsewhere.
        if (p.scheduledDay != day) return false;
        Status s = p.status;
        if (s != Status.Active && s != Status.Failed) return false;

        // Consume the entry before any external call, so this entry can never be charged twice.
        p.scheduledDay = 0;
        uint32 period = p.periodDay;

        bool ok = p.amount <= maxAmount[p.token] && _transfer(p);

        if (ok) {
            uint32 next = _nextPeriodAfter(period, p.intervalDays, today_);
            p.periodDay = next;
            p.failCount = 0;
            p.status = Status.Active;
            _schedule(id, p, next);
            emit PaymentCollected(id, p.payer, p.payee, p.token, p.amount, period);
        } else {
            uint8 fails = p.failCount + 1;
            p.failCount = fails;
            p.status = Status.Failed;
            uint32 retryDay;
            if (fails <= MAX_RETRIES) {
                retryDay = today_ + 1;
                _schedule(id, p, retryDay);
            }
            emit PaymentFailed(id, period, fails, retryDay);
        }
        return true;
    }

    /// Moves the money. Returns false instead of reverting, so one bad payment never blocks the others.
    function _transfer(Plan storage p) private returns (bool) {
        // Make sure the callee really gets TRANSFER_GAS (EIP-150 forwards at most 63/64 of what's left).
        // Without this, a caller could send too little gas on purpose and get good payments marked failed.
        if (gasleft() < (TRANSFER_GAS * 64) / 63 + 5_000) revert InsufficientGas();

        bool success;
        bytes memory ret;
        if (p.mode == Mode.BatchPayer) {
            (success, ret) = p.token.call{gas: TRANSFER_GAS}(
                abi.encodeCall(IERC20.transferFrom, (p.payer, p.payee, uint256(p.amount)))
            );
            // Accept tokens that return true, and tokens that return nothing (but only if they are contracts).
            return
                success
                    && (ret.length == 0 ? p.token.code.length > 0 : (ret.length == 32 && uint256(bytes32(ret)) == 1));
        }

        // Delegated7702: the payer's EOA must currently be delegated to our delegate code. Without this check,
        // a call to a plain EOA would "succeed" while moving nothing.
        if (p.payer.codehash != delegationCodeHash) return false;
        (success, ret) = p.payer.call{gas: TRANSFER_GAS}(
            abi.encodeCall(RecurringDelegate.pay, (p.token, p.payee, uint256(p.amount)))
        );
        return success && ret.length == 32 && bytes32(ret) == bytes32(RecurringDelegate.pay.selector);
    }

    function _schedule(uint256 id, Plan storage p, uint32 day) private {
        _calendar[day].push(id);
        p.scheduledDay = day;
    }

    function _hasWork(uint32 day, uint256 idx, uint32 today_) private view returns (bool) {
        return idx < _calendar[day].length || day < today_;
    }

    function _checkToken(address token_) private view {
        if (token_ != address(token) && token_ != NATIVE) revert BadToken();
    }

    function _checkMode(address token_, Mode mode) private pure {
        if (mode != Mode.BatchPayer && mode != Mode.Delegated7702) revert BadMode();
        if (token_ == NATIVE && mode != Mode.Delegated7702) revert NativeNeeds7702();
    }

    function _today() private view returns (uint32) {
        return uint32(block.timestamp / 1 days);
    }

    /// First billing day strictly after `today_` on the rhythm period, period + interval, ...
    /// Requires period <= today_. Missed periods are skipped, never charged in a lump.
    function _nextPeriodAfter(uint32 period, uint16 interval, uint32 today_) private pure returns (uint32) {
        uint32 i = interval;
        return period + i * ((today_ - period) / i + 1);
    }

    /// First billing day on or after `day` on the rhythm period, period + interval, ...
    function _firstPeriodAtOrAfter(uint32 period, uint16 interval, uint32 day) private pure returns (uint32) {
        if (period >= day) return period;
        uint32 i = interval;
        return period + i * ((day - period + i - 1) / i);
    }
}
