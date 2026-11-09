// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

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
