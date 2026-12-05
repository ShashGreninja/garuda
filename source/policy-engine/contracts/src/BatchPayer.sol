// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

/// @notice Pays several payees in one transaction. One contract per payer, deployed by that
/// payer. It holds no funds and stores no mandates: every call brings its own list and the
/// exact ETH to spend, so the policy engine (caps, ledger, approval) stays the source of truth.
contract BatchPayer {
    address public immutable owner;

    error NotOwner();
    error LengthMismatch();
    error ValueMismatch(uint256 sent, uint256 listed);
    error TransferFailed(uint256 index, address payee);
    error RefundFailed();

    /// @notice One chunk of a one-off `pay` run (development). `paid + failed` is the list length.
    event ChunkPaid(bytes32 indexed chunk, uint256 paid, uint256 failed, uint256 refunded);
    /// @notice A payment `payChunk` skipped with `atomic == false`; its ETH went back to the owner.
    event PaymentFailed(bytes32 indexed chunk, uint256 index, address payee, uint256 amount);

    constructor() {
        owner = msg.sender;
    }

    /// @dev All-or-nothing: if any transfer fails the whole batch reverts and nothing moves,
    /// so every ledger entry in the batch settles the same way. Payees only get the 2300-gas
    /// stipend, so a payee contract cannot burn the batch's gas; the engine never batches
    /// payees that have code.
    function pay(address[] calldata to, uint256[] calldata amounts) external payable {
        if (msg.sender != owner) revert NotOwner();
        uint256 n = to.length;
        if (n != amounts.length) revert LengthMismatch();
        uint256 total;
        for (uint256 i; i < n; ++i) {
            total += amounts[i];
            (bool ok,) = to[i].call{value: amounts[i], gas: 0}("");
            if (!ok) revert TransferFailed(i, to[i]);
        }
        if (total != msg.value) revert ValueMismatch(msg.value, total);
    }

    /// @notice Pays one chunk and reports it under `chunk`, the engine's id for it.
    /// @dev `atomic == true`: any failed transfer reverts the chunk (modes B and B.1).
    /// `atomic == false`: a failed transfer is skipped, logged with `PaymentFailed`, and its
    /// ETH is refunded to the owner in this same call (mode B.2). The value is checked before
    /// anything moves, so a short `msg.value` can never look like failed payments.
    function payChunk(bytes32 chunk, address[] calldata to, uint256[] calldata amounts, bool atomic)
        external
        payable
    {
        if (msg.sender != owner) revert NotOwner();
        uint256 n = to.length;
        if (n != amounts.length) revert LengthMismatch();
        uint256 total;
        for (uint256 i; i < n; ++i) {
            total += amounts[i];
        }
        if (total != msg.value) revert ValueMismatch(msg.value, total);
        uint256 refund;
        uint256 failed;
        for (uint256 i; i < n; ++i) {
            (bool ok,) = to[i].call{value: amounts[i], gas: 0}("");
            if (!ok) {
                if (atomic) revert TransferFailed(i, to[i]);
                refund += amounts[i];
                ++failed;
                emit PaymentFailed(chunk, i, to[i], amounts[i]);
            }
        }
        if (refund != 0) {
            (bool ok,) = msg.sender.call{value: refund}("");
            if (!ok) revert RefundFailed();
        }
        emit ChunkPaid(chunk, n - failed, failed, refund);
    }
}
