// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Script, console} from "forge-std/Script.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {RecurringPayments} from "../src/RecurringPayments.sol";
import {MockUSDC} from "../test/mocks/MockUSDC.sol";

/// Deploys RecurringPayments to Sepolia or a local anvil. Sign with a Foundry keystore, never a raw key:
///
///   OWNER=0x... TOKEN=0x... MAX_TOKEN_AMOUNT=1000000000 MAX_ETH_AMOUNT=1000000000000000000 \
///   forge script script/Deploy.s.sol --rpc-url sepolia --account <keystore-name> --sender <address> --broadcast
///
/// On anvil, leave TOKEN unset to deploy a MockUSDC first.
contract Deploy is Script {
    uint256 internal constant SEPOLIA = 11_155_111;
    uint256 internal constant ANVIL = 31_337;

    function run() external returns (RecurringPayments hub) {
        require(block.chainid == SEPOLIA || block.chainid == ANVIL, "testnets only: Sepolia or anvil");

        address owner = vm.envAddress("OWNER");
        uint256 maxToken = vm.envUint("MAX_TOKEN_AMOUNT");
        uint256 maxEth = vm.envUint("MAX_ETH_AMOUNT");
        require(maxToken <= type(uint128).max && maxEth <= type(uint128).max, "max amount too large");
        address token = vm.envOr("TOKEN", address(0));

        vm.startBroadcast();
        if (token == address(0)) {
            require(block.chainid == ANVIL, "set TOKEN on Sepolia");
            token = address(new MockUSDC());
            console.log("MockUSDC:", token);
        }
        hub = new RecurringPayments(IERC20(token), uint128(maxToken), uint128(maxEth), owner);
        vm.stopBroadcast();

        console.log("RecurringPayments:", address(hub));
        console.log("RecurringDelegate (EIP-7702 target):", address(hub.delegate()));
    }
}
