// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {MandateLib} from "./MandateLib.sol";

/// @notice EIP-7702 delegate for recurring payments (the daemon's `recurring`). The payer's
/// account delegates to this code once and registers its mandates in the same transaction;
/// from then on each payee collects its own due cycles, with no further signature from the
/// payer. The money leaves the payer's own balance (`address(this)` is the payer).
/// @dev Unlike `BatchExecutor` this delegate keeps state: the mandates and how many cycles of
/// each were paid. It lives in one ERC-7201 namespace so it can't collide with storage left by
/// another delegation of the same account. Only the account itself (a transaction it signed,
/// sent to itself) may add, pause, resume or cancel mandates. Only a mandate's payee may
/// collect it, and only the cycles already due, each for the approved amount.
contract MandateExecutor {
    using MandateLib for MandateLib.Mandate;

    /// @custom:storage-location erc7201:policyengine.mandates.v1
    struct Store {
        uint256 next;
        mapping(uint256 => MandateLib.Mandate) mandates;
    }

    /// keccak256(abi.encode(uint256(keccak256("policyengine.mandates.v1")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant SLOT = 0xceaae2a4310b918c9128d210a981e3ae4b7089f86d31eda93c4d57d70ae8c200;

    /// At most this many cycles per mandate (the engine's `MAX_CYCLES`).
    uint32 public constant MAX_CYCLES = 1000;

    uint8 public constant PAUSED = 1;
    uint8 public constant RESUMED = 2;
    uint8 public constant CANCELLED = 3;

    error NotSelf();
    error NotPayee(uint256 id);
    error Inactive(uint256 id);
    error UnknownMandate(uint256 id);
    error BadMandate(uint256 index);
    error NothingDue();
    error TransferFailed();

    event MandateAdded(
        uint256 indexed id, address indexed payee, uint128 amount, uint128 cap, uint32 start, uint32 every, uint32 count
    );
    event MandateChanged(uint256 indexed id, uint8 kind);
    /// Cycles `from` .. `from + count - 1` were skipped on resume and will never be paid.
    event CyclesSkipped(uint256 indexed id, uint32 from, uint32 count);
    /// One event per paid cycle, so the engine logs exactly one history row for each.
    event CyclePaid(uint256 indexed id, address indexed payee, uint32 cycle, uint32 due, uint256 amount);

    modifier onlySelf() {
        if (msg.sender != address(this)) revert NotSelf();
        _;
    }

    function _store() private pure returns (Store storage s) {
        bytes32 slot = SLOT;
        assembly {
            s.slot := slot
        }
    }

    function _get(uint256 id) private view returns (MandateLib.Mandate storage m) {
        Store storage s = _store();
        if (id == 0 || id > s.next) revert UnknownMandate(id);
        m = s.mandates[id];
    }

    function _today() private view returns (uint32) {
        return uint32(block.timestamp / 1 days);
    }

    // ---- The account itself ----

    /// @notice Registers mandates; ids are consecutive from `firstId`. `paid`, `paused` and
    /// `cancelled` of the input are ignored.
    function addMandates(MandateLib.Mandate[] calldata list) external onlySelf returns (uint256 firstId) {
        Store storage s = _store();
        firstId = s.next + 1;
        for (uint256 i; i < list.length; ++i) {
            MandateLib.Mandate calldata m = list[i];
            if (
                m.payee == address(0) || m.amount == 0 || m.amount > m.cap || m.count == 0
                    || m.every == MandateLib.MONTHS_FLAG
                    || m.count > MAX_CYCLES
            ) revert BadMandate(i);
            uint256 id = ++s.next;
            s.mandates[id] = MandateLib.Mandate({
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
            emit MandateAdded(id, m.payee, m.amount, m.cap, m.start, m.every, m.count);
        }
    }

    function pause(uint256 id) external onlySelf {
        MandateLib.Mandate storage m = _get(id);
        if (m.cancelled || m.paused) revert Inactive(id);
        m.paused = true;
        emit MandateChanged(id, PAUSED);
    }

    /// @notice Unpauses. Cycles that fell due before today are skipped unless `payMissed`.
    function resume(uint256 id, bool payMissed) external onlySelf {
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

    function cancel(uint256 id) external onlySelf {
        MandateLib.Mandate storage m = _get(id);
        if (m.cancelled) revert Inactive(id);
        m.cancelled = true;
        emit MandateChanged(id, CANCELLED);
    }

    /// @notice Cancels every mandate, before the delegation is revoked, so a later delegation
    /// back to this code can't revive them.
    /// @dev ponytail: loops over every id ever added; batch it if an account ever has thousands.
    function cancelAll() external onlySelf {
        Store storage s = _store();
        for (uint256 id = 1; id <= s.next; ++id) {
            MandateLib.Mandate storage m = s.mandates[id];
            if (!m.cancelled) {
                m.cancelled = true;
                emit MandateChanged(id, CANCELLED);
            }
        }
    }

    // ---- Payees ----

    /// @notice Pays the caller every due, unpaid cycle of mandate `id`.
    function collect(uint256 id) external {
        uint256 total = _collect(id, _today());
        if (total == 0) revert NothingDue();
        _send(total);
    }

    /// @notice `collect` for several mandates of the same payee, in one transfer. Mandates with
    /// nothing due are skipped; it reverts only if nothing at all is due.
    function collectMany(uint256[] calldata ids) external {
        uint32 today = _today();
        uint256 total;
        for (uint256 i; i < ids.length; ++i) {
            total += _collect(ids[i], today);
        }
        if (total == 0) revert NothingDue();
        _send(total);
    }

    /// Marks the due cycles paid (before any transfer) and returns what they come to.
    function _collect(uint256 id, uint32 today) private returns (uint256 total) {
        MandateLib.Mandate storage m = _get(id);
        if (m.payee != msg.sender) revert NotPayee(id);
        if (m.cancelled || m.paused) revert Inactive(id);
        MandateLib.Mandate memory mm = m;
        uint32 dueNow = mm.dueBy(today);
        if (dueNow <= mm.paid) return 0;
        m.paid = dueNow;
        for (uint32 c = mm.paid; c < dueNow; ++c) {
            emit CyclePaid(id, msg.sender, c, mm.due(c), mm.amount);
        }
        total = uint256(mm.amount) * (dueNow - mm.paid);
    }

    function _send(uint256 total) private {
        (bool ok,) = msg.sender.call{value: total}("");
        if (!ok) revert TransferFailed();
    }

    // ---- Views ----

    function mandateCount() external view returns (uint256) {
        return _store().next;
    }

    function mandate(uint256 id) external view returns (MandateLib.Mandate memory) {
        return _get(id);
    }

    /// @notice Cycles collectable now and what they come to (0 when paused or cancelled).
    function collectable(uint256 id) external view returns (uint32 cycles, uint256 amount) {
        MandateLib.Mandate memory m = _get(id);
        if (m.cancelled || m.paused) return (0, 0);
        uint32 dueNow = m.dueBy(_today());
        if (dueNow > m.paid) cycles = dueNow - m.paid;
        amount = uint256(m.amount) * cycles;
    }

    function dueDay(uint256 id, uint32 n) external view returns (uint32) {
        return _get(id).due(n);
    }

    // ---- Receiving ----

    /// @dev A delegated account runs this code for every call it receives, so it must still
    /// accept plain ETH and NFTs sent with safeTransferFrom.
    receive() external payable {}

    function onERC721Received(address, address, uint256, bytes calldata) external pure returns (bytes4) {
        return this.onERC721Received.selector;
    }

    function onERC1155Received(address, address, uint256, uint256, bytes calldata) external pure returns (bytes4) {
        return this.onERC1155Received.selector;
    }

    function onERC1155BatchReceived(address, address, uint256[] calldata, uint256[] calldata, bytes calldata)
        external
        pure
        returns (bytes4)
    {
        return this.onERC1155BatchReceived.selector;
    }
}
