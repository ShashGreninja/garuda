// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {MandateLib} from "./MandateLib.sol";

/// @notice Recurring payments paid from a deposit (the daemon's `recurring` with
/// `method: "batch_payer"`). One contract per payer, deployed by that payer. The payer
/// deposits ahead of time and registers mandates; an executor key the engine holds then pays
/// every due cycle with `runDue`, so nobody approves each cycle.
/// @dev The executor can only call `runDue`: it can't add mandates, change one, or move the
/// deposit anywhere but to a mandate's payee, for a cycle that is due, at the approved amount.
/// Mandate ids start at `FIRST_ID` so they never collide with the same wallet's EIP-7702
/// mandates (`MandateExecutor` counts from 1), and the engine can name both by id.
contract RecurringPayer {
    using MandateLib for MandateLib.Mandate;

    /// ids are `FIRST_ID`, `FIRST_ID + 1`, ...
    uint256 public constant FIRST_ID = 1_000_001;
    /// At most this many cycles per mandate (the engine's `MAX_CYCLES`).
    uint32 public constant MAX_CYCLES = 1000;
    /// At most this many days early a cycle may be paid (the CLI's `--align-days`).
    uint8 public constant MAX_ALIGN_DAYS = 31;

    uint8 public constant PAUSED = 1;
    uint8 public constant RESUMED = 2;
    uint8 public constant CANCELLED = 3;

    /// `CycleUnpaid` reasons.
    uint8 public constant SHORT = 1;
    uint8 public constant REFUSED = 2;

    /// How a mandate is run.
    struct Terms {
        /// Pay a cycle up to this many days before it is due, so nearby cycles share a run.
        uint8 alignDays;
        /// Of the cycles already overdue at a run, pay only the latest; skip the rest.
        bool skipMissed;
    }

    address public immutable owner;
    address public executor;
    uint256 public next = FIRST_ID - 1;
    mapping(uint256 => MandateLib.Mandate) private _mandates;
    mapping(uint256 => Terms) public terms;

    error NotOwner();
    error NotRunner();
    error Inactive(uint256 id);
    error UnknownMandate(uint256 id);
    error BadMandate(uint256 index);
    error BadTerms();
    error TransferFailed();

    event MandateAdded(
        uint256 indexed id, address indexed payee, uint128 amount, uint128 cap, uint32 start, uint32 every, uint32 count
    );
    event MandateChanged(uint256 indexed id, uint8 kind);
    event CyclesSkipped(uint256 indexed id, uint32 from, uint32 count);
    /// One event per paid cycle, so the engine logs exactly one history row for each.
    event CyclePaid(uint256 indexed id, address indexed payee, uint32 cycle, uint32 due, uint256 amount);
    /// A due cycle a run couldn't pay: the deposit was short, or the payee refused the ETH.
    /// It stays unpaid; the next run tries again.
    event CycleUnpaid(uint256 indexed id, uint32 cycle, uint32 due, uint8 reason);
    event Deposited(address indexed from, uint256 amount);
    event Withdrawn(uint256 amount);
    event ExecutorSet(address executor);

    modifier onlyOwner() {
        if (msg.sender != owner) revert NotOwner();
        _;
    }

    /// @notice Deploys with the first mandates and deposit, so setting up is one transaction.
    constructor(address executor_, MandateLib.Mandate[] memory list, Terms memory t) payable {
        owner = msg.sender;
        executor = executor_;
        emit ExecutorSet(executor_);
        _add(list, t);
    }

    function _get(uint256 id) private view returns (MandateLib.Mandate storage m) {
        if (id < FIRST_ID || id > next) revert UnknownMandate(id);
        m = _mandates[id];
    }

    function _today() private view returns (uint32) {
        return uint32(block.timestamp / 1 days);
    }

    // ---- The owner ----

    receive() external payable {
        emit Deposited(msg.sender, msg.value);
    }

    /// @notice Registers mandates with the same terms, ids consecutive from `firstId`. ETH
    /// sent along is deposited. `paid`, `paused` and `cancelled` of the input are ignored.
    function addMandates(MandateLib.Mandate[] calldata list, Terms calldata t)
        external
        payable
        onlyOwner
        returns (uint256 firstId)
    {
        return _add(list, t);
    }

    function _add(MandateLib.Mandate[] memory list, Terms memory t) private returns (uint256 firstId) {
        if (t.alignDays > MAX_ALIGN_DAYS) revert BadTerms();
        if (msg.value != 0) emit Deposited(msg.sender, msg.value);
        firstId = next + 1;
        for (uint256 i; i < list.length; ++i) {
            MandateLib.Mandate memory m = list[i];
            if (
                m.payee == address(0) || m.amount == 0 || m.amount > m.cap || m.count == 0
                    || m.every == MandateLib.MONTHS_FLAG
                    || m.count > MAX_CYCLES
            ) revert BadMandate(i);
            uint256 id = ++next;
            _mandates[id] = MandateLib.Mandate({
                payee: m.payee,
                amount: m.amount,
                cap: m.cap,
                start: m.start,
                every: m.every,
                count: m.count,
                paid: 0,
                paused: false,
                cancelled: false
            });
            terms[id] = t;
            emit MandateAdded(id, m.payee, m.amount, m.cap, m.start, m.every, m.count);
        }
    }

    function pause(uint256 id) external onlyOwner {
        MandateLib.Mandate storage m = _get(id);
        if (m.cancelled || m.paused) revert Inactive(id);
        m.paused = true;
        emit MandateChanged(id, PAUSED);
    }

    /// @notice Unpauses. Cycles that fell due before today are skipped unless `payMissed`.
    function resume(uint256 id, bool payMissed) external onlyOwner {
        MandateLib.Mandate storage m = _get(id);
        if (m.cancelled || !m.paused) revert Inactive(id);
        m.paused = false;
        if (!payMissed) {
            uint32 today = _today();
            uint32 before = today == 0 ? 0 : m.dueBy(today - 1);
            if (before > m.paid) {
                emit CyclesSkipped(id, m.paid, before - m.paid);
                m.paid = before;
            }
        }
        emit MandateChanged(id, RESUMED);
    }

    function cancel(uint256 id) external onlyOwner {
        MandateLib.Mandate storage m = _get(id);
        if (m.cancelled) revert Inactive(id);
        m.cancelled = true;
        emit MandateChanged(id, CANCELLED);
    }

    /// @notice Replaces the executor; `address(0)` leaves only the owner able to run.
    function setExecutor(address executor_) external onlyOwner {
        executor = executor_;
        emit ExecutorSet(executor_);
    }

    /// @notice Takes `amount` of the deposit back. The owner may always withdraw: cycles the
    /// deposit no longer covers are reported unpaid when they fall due.
    function withdraw(uint256 amount) external onlyOwner {
        emit Withdrawn(amount);
        (bool ok,) = owner.call{value: amount}("");
        if (!ok) revert TransferFailed();
    }

    // ---- The owner or the executor ----

    /// @notice Pays every due cycle of mandates `ids` from the deposit. Never reverts for a
    /// mandate with nothing due, paused or cancelled (it is skipped), or for a cycle it can't
    /// pay (`CycleUnpaid`, and that mandate's later cycles wait for the next run).
    /// @dev Payees get only the 2300-gas stipend, so a payee can neither re-enter nor burn the
    /// run's gas, and `paid` can be written after the transfers.
    function runDue(uint256[] calldata ids) external {
        if (msg.sender != executor && msg.sender != owner) revert NotRunner();
        uint32 today = _today();
        for (uint256 i; i < ids.length; ++i) {
            uint256 id = ids[i];
            MandateLib.Mandate storage s = _get(id);
            MandateLib.Mandate memory m = s;
            if (m.cancelled || m.paused) continue;
            (uint32 from, uint32 upTo) = _window(m, terms[id], today);
            if (from > m.paid) emit CyclesSkipped(id, m.paid, from - m.paid);
            uint32 c = from;
            for (; c < upTo; ++c) {
                uint32 day = m.due(c);
                if (address(this).balance < m.amount) {
                    emit CycleUnpaid(id, c, day, SHORT);
                    break;
                }
                (bool ok,) = m.payee.call{value: m.amount, gas: 0}("");
                if (!ok) {
                    emit CycleUnpaid(id, c, day, REFUSED);
                    break;
                }
                emit CyclePaid(id, m.payee, c, day, m.amount);
            }
            if (c != m.paid) s.paid = c;
        }
    }

    /// The cycles a run pays: from the first unpaid (or, with `skipMissed`, the latest
    /// overdue) up to the last due within `alignDays` from today.
    function _window(MandateLib.Mandate memory m, Terms memory t, uint32 today)
        private
        pure
        returns (uint32 from, uint32 upTo)
    {
        from = m.paid;
        upTo = m.dueBy(today + t.alignDays);
        if (t.skipMissed) {
            uint32 overdue = m.dueBy(today);
            if (overdue > from + 1) from = overdue - 1;
        }
        if (upTo < from) upTo = from;
    }

    // ---- Views ----

    function mandate(uint256 id) external view returns (MandateLib.Mandate memory) {
        return _get(id);
    }

    /// @notice What `runDue([id])` would pay now if the deposit covered it: the cycles and
    /// what they come to (0 when paused or cancelled).
    function dueNow(uint256 id) external view returns (uint32 cycles, uint256 amount) {
        MandateLib.Mandate memory m = _get(id);
        if (m.cancelled || m.paused) return (0, 0);
        (uint32 from, uint32 upTo) = _window(m, terms[id], _today());
        cycles = upTo - from;
        amount = uint256(m.amount) * cycles;
    }

    function dueDay(uint256 id, uint32 n) external view returns (uint32) {
        return _get(id).due(n);
    }
}
