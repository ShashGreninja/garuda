// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {TokenCall} from "./TokenCall.sol";

/// @notice Pays several payees in one transaction. One contract per payer, deployed by that
/// payer. It holds no funds and stores no mandates: every call brings its own list and the
/// exact ETH (or, for `payTokenChunk`, pulls the exact tokens) to spend, so the policy engine
/// (caps, ledger, approval) stays the source of truth.
contract BatchPayer {
    address public immutable owner;

    error NotOwner();
    error LengthMismatch();
    error ValueMismatch(uint256 sent, uint256 listed);
    error TransferFailed(uint256 index, address payee);
    error RefundFailed();
    error PullFailed(address token, uint256 amount);

    /// @notice One chunk of a one-off `pay` run (f020203). `paid + failed` is the list length.
    event ChunkPaid(bytes32 indexed chunk, uint256 paid, uint256 failed, uint256 refunded);
    /// @notice A payment `payChunk` skipped with `atomic == false`; its ETH went back to the owner.
    event PaymentFailed(bytes32 indexed chunk, uint256 index, address payee, uint256 amount);
    /// @notice One chunk of ERC-20 payments (D96). `refunded` tokens went back to the owner.
    event TokenChunkPaid(
        bytes32 indexed chunk, address indexed token, uint256 paid, uint256 failed, uint256 refunded
    );
    /// @notice A token payment `payTokenChunk` skipped with `atomic == false`.
    event TokenPaymentFailed(bytes32 indexed chunk, uint256 index, address payee, uint256 amount);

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

    /// @notice Pays one chunk of ERC-20 `token` (D96). The owner has approved exactly the
    /// chunk's total to this contract on the same card: it is pulled in one `transferFrom`,
    /// so no allowance is left standing, then paid out.
    /// @dev `atomic == true`: any failed transfer reverts the chunk, the pull included.
    /// `atomic == false`: a failed transfer is skipped, logged with `TokenPaymentFailed`, and
    /// its tokens go back to the owner in this same call. The contract never keeps tokens.
    function payTokenChunk(
        bytes32 chunk,
        address token,
        address[] calldata to,
        uint256[] calldata amounts,
        bool atomic
    ) external {
        if (msg.sender != owner) revert NotOwner();
        uint256 n = to.length;
        if (n != amounts.length) revert LengthMismatch();
        uint256 total;
        for (uint256 i; i < n; ++i) {
            total += amounts[i];
        }
        if (!TokenCall.transferFrom(token, msg.sender, address(this), total)) revert PullFailed(token, total);
        uint256 refund;
        uint256 failed;
        for (uint256 i; i < n; ++i) {
            if (!TokenCall.transfer(token, to[i], amounts[i])) {
                if (atomic) revert TransferFailed(i, to[i]);
                refund += amounts[i];
                ++failed;
                emit TokenPaymentFailed(chunk, i, to[i], amounts[i]);
            }
        }
        if (refund != 0 && !TokenCall.transfer(token, msg.sender, refund)) revert RefundFailed();
        emit TokenChunkPaid(chunk, token, n - failed, failed, refund);
    }
}
