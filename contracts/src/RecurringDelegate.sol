// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";

/// @title RecurringDelegate
/// @notice Code a payer's EOA delegates to with EIP-7702 (Delegated7702 mode). It runs *as the payer's
/// account*, so `address(this)` is the payer and the money leaves the payer's own balance.
///
/// Safety:
///   - Only HUB (the RecurringPayments contract) can call `pay`, and HUB only does so for a plan the payer
///     accepted, for the accepted amount, once per billing period.
///   - It uses no storage, so it can't clash with storage left by another delegate.
///   - The payer keeps their key and can re-delegate or clear the delegation at any time.
contract RecurringDelegate {
    using SafeERC20 for IERC20;

    /// Gas handed to the payee on an ETH transfer, so a payee contract can't burn the whole batch's gas.
    uint256 public constant NATIVE_GAS = 50_000;

    address public immutable HUB;

    error NotHub();
    error NativeTransferFailed();

    constructor(address hub) {
        HUB = hub;
    }

    /// @return The function selector, so HUB can tell a real payment from a call to a plain EOA.
    function pay(address token, address to, uint256 amount) external returns (bytes4) {
        if (msg.sender != HUB) revert NotHub();
        if (token == address(0)) {
            (bool ok,) = payable(to).call{value: amount, gas: NATIVE_GAS}("");
            if (!ok) revert NativeTransferFailed();
        } else {
            IERC20(token).safeTransfer(to, amount);
        }
        return RecurringDelegate.pay.selector;
    }

    /// A delegated EOA runs this code for every incoming call, so it must still accept plain ETH and NFTs.
    receive() external payable {}

    function onERC721Received(address, address, uint256, bytes calldata) external pure returns (bytes4) {
        return RecurringDelegate.onERC721Received.selector;
    }

    function onERC1155Received(address, address, uint256, uint256, bytes calldata) external pure returns (bytes4) {
        return RecurringDelegate.onERC1155Received.selector;
    }

    function onERC1155BatchReceived(address, address, uint256[] calldata, uint256[] calldata, bytes calldata)
        external
        pure
        returns (bytes4)
    {
        return RecurringDelegate.onERC1155BatchReceived.selector;
    }
}
