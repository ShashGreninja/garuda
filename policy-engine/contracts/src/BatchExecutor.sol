// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {TokenCall} from "./TokenCall.sol";

/// @notice EIP-7702 delegate: a payer's own account (EOA) points its code at this contract and
/// then pays several payees from its own balance in one self-call. Shared by every payer on a
/// chain; nothing to deploy per payer.
/// @dev Stateless on purpose: it never writes storage, so it cannot collide with storage left
/// by an earlier or later delegation of the same account.
contract BatchExecutor {
    error NotSelf();
    error LengthMismatch();
    error ValueMismatch(uint256 sent, uint256 listed);
    error TransferFailed(uint256 index, address payee);

    /// @notice One chunk of a one-off `pay` run (f020203), logged by the delegated account.
    event ChunkPaid(bytes32 indexed chunk, uint256 paid, uint256 failed, uint256 refunded);
    /// @notice A payment `payChunk` skipped with `atomic == false`. Its ETH never left the account.
    event PaymentFailed(bytes32 indexed chunk, uint256 index, address payee, uint256 amount);
    /// @notice One chunk of ERC-20 payments (D96), logged by the delegated account.
    event TokenChunkPaid(
        bytes32 indexed chunk, address indexed token, uint256 paid, uint256 failed, uint256 refunded
    );
    /// @notice A token payment `payTokenChunk` skipped with `atomic == false`; it never left.
    event TokenPaymentFailed(bytes32 indexed chunk, uint256 index, address payee, uint256 amount);

    /// @notice Same rules as `BatchPayer.payChunk`. There is nothing to refund: the account pays
    /// itself `msg.value`, so a skipped payment's ETH simply stays in the account.
    function payChunk(bytes32 chunk, address[] calldata to, uint256[] calldata amounts, bool atomic)
        external
        payable
    {
        if (msg.sender != address(this)) revert NotSelf();
        uint256 n = to.length;
        if (n != amounts.length) revert LengthMismatch();
        uint256 total;
        for (uint256 i; i < n; ++i) {
            total += amounts[i];
        }
        if (total != msg.value) revert ValueMismatch(msg.value, total);
        uint256 kept;
        uint256 failed;
        for (uint256 i; i < n; ++i) {
            (bool ok,) = to[i].call{value: amounts[i], gas: 0}("");
            if (!ok) {
                if (atomic) revert TransferFailed(i, to[i]);
                kept += amounts[i];
                ++failed;
                emit PaymentFailed(chunk, i, to[i], amounts[i]);
            }
        }
        emit ChunkPaid(chunk, n - failed, failed, kept);
    }

    /// @dev Only the account itself (a transaction it signed, sent to itself) may spend.
    /// Under EIP-7702 `address(this)` is the delegating account.
    function pay(address[] calldata to, uint256[] calldata amounts) external payable {
        if (msg.sender != address(this)) revert NotSelf();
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

    /// @notice ERC-20 version of `payChunk` (D96): the account transfers `token` itself, so
    /// there is no allowance and nothing to refund; a skipped payment's tokens stay put.
    function payTokenChunk(
        bytes32 chunk,
        address token,
        address[] calldata to,
        uint256[] calldata amounts,
        bool atomic
    ) external {
        if (msg.sender != address(this)) revert NotSelf();
        uint256 n = to.length;
        if (n != amounts.length) revert LengthMismatch();
        uint256 failed;
        for (uint256 i; i < n; ++i) {
            if (!TokenCall.transfer(token, to[i], amounts[i])) {
                if (atomic) revert TransferFailed(i, to[i]);
                ++failed;
                emit TokenPaymentFailed(chunk, i, to[i], amounts[i]);
            }
        }
        emit TokenChunkPaid(chunk, token, n - failed, failed, 0);
    }

    /// @dev Without this, a delegated account would reject plain ETH sent to it.
    receive() external payable {}

    /// @dev A delegated account runs this code for every call it receives, so it must still accept
    /// NFTs sent with safeTransferFrom (which call these hooks and revert without the right answer).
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
