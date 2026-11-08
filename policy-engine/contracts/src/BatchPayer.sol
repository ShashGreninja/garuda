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
}
