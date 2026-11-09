// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {RecurringPayments} from "../src/RecurringPayments.sol";
import {MockUSDC} from "./mocks/MockUSDC.sol";

abstract contract Base is Test {
    RecurringPayments internal hub;
    MockUSDC internal usdc;

    address internal admin = makeAddr("admin");
    address internal org = makeAddr("org"); // payee that proposes plans
    address internal alice = makeAddr("alice"); // payer
    address internal mallory = makeAddr("mallory"); // attacker

    uint128 internal constant AMOUNT = 100e6; // 100 mUSDC
    uint128 internal constant MAX_TOKEN = 10_000e6;
    uint128 internal constant MAX_ETH = 5 ether;
    address internal constant NATIVE = address(0);

    RecurringPayments.Mode internal constant ALLOWANCE = RecurringPayments.Mode.Allowance;
    RecurringPayments.Mode internal constant D7702 = RecurringPayments.Mode.Delegated7702;

    function setUp() public virtual {
        vm.warp(1_750_000_000);
        usdc = new MockUSDC();
        hub = new RecurringPayments(usdc, MAX_TOKEN, MAX_ETH, admin);
    }

    function _today() internal view returns (uint32) {
        return uint32(vm.getBlockTimestamp() / 1 days);
    }

    function _skipDays(uint256 n) internal {
        vm.warp(vm.getBlockTimestamp() + n * 1 days);
    }

    function _fundAndApprove(address who, uint256 amount) internal {
        usdc.mint(who, amount);
        vm.prank(who);
        usdc.approve(address(hub), amount);
    }

    /// Payee proposes with first due day = today, payer accepts.
    function _plan(
        address payee,
        address payer,
        address token,
        uint128 amount,
        uint16 interval,
        RecurringPayments.Mode mode
    ) internal returns (uint256 id) {
        vm.prank(payee);
        id = hub.propose(payer, token, amount, interval, _today());
        vm.prank(payer);
        hub.accept(id, mode);
    }

    /// Calls processDue until nothing is left, like the bot does.
    function _drain() internal {
        for (uint256 i; i < 100; ++i) {
            (, bool more) = hub.processDue(50);
            if (!more) return;
        }
        revert("drain did not finish");
    }

    function _status(uint256 id) internal view returns (RecurringPayments.Status) {
        return hub.getPlan(id).status;
    }
}
