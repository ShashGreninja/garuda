// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {RecurringPayments} from "../src/RecurringPayments.sol";
import {RecurringDelegate} from "../src/RecurringDelegate.sol";
import {Base} from "./Base.t.sol";

/// Payee whose receive() burns all gas it is given.
contract GasBurner {
    receive() external payable {
        while (true) {}
    }
}

/// Payee that tries to call back into the hub while being paid.
contract Reenterer {
    RecurringPayments internal immutable hub;

    constructor(RecurringPayments hub_) {
        hub = hub_;
    }

    receive() external payable {
        hub.processDue(1);
    }
}

/// Delegated7702 mode: the payer's EOA delegates to RecurringDelegate and pays from its own balance.
/// The key below is a throwaway test key that only exists inside the local test EVM.
contract Recurring7702Test is Base {
    address payable internal eoa;
    uint256 internal eoaKey;

    function setUp() public override {
        super.setUp();
        (address a, uint256 k) = makeAddrAndKey("eoa-payer");
        eoa = payable(a);
        eoaKey = k;
    }

    function _delegateEoa() internal {
        vm.signAndAttachDelegation(address(hub.delegate()), eoaKey);
        (bool ok,) = eoa.call(""); // any call carries the authorization
        require(ok, "delegation call failed");
        assertEq(eoa.codehash, hub.delegationCodeHash(), "eoa delegated");
    }

    function test_EthPayment_NoApprovalNeeded() public {
        _delegateEoa();
        vm.deal(eoa, 10 ether);
        _plan(org, eoa, NATIVE, 1 ether, 15, D7702);

        _drain();
        assertEq(org.balance, 1 ether);
        _skipDays(15);
        _drain();
        assertEq(org.balance, 2 ether);
        assertEq(eoa.balance, 8 ether);
    }

    function test_Erc20Payment_NoApprovalNeeded() public {
        _delegateEoa();
        usdc.mint(eoa, 1_000e6);
        _plan(org, eoa, address(usdc), AMOUNT, 15, D7702);
        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT);
        assertEq(usdc.allowance(eoa, address(hub)), 0);
    }

    function test_NotDelegated_FailsSafely() public {
        vm.deal(eoa, 10 ether);
        uint256 id = _plan(org, eoa, NATIVE, 1 ether, 15, D7702);
        _drain();
        assertEq(org.balance, 0);
        assertEq(uint8(_status(id)), uint8(RecurringPayments.Status.Failed));
    }

    function test_OnlyHubCanCallDelegatedAccount() public {
        _delegateEoa();
        vm.deal(eoa, 10 ether);
        vm.expectRevert(RecurringDelegate.NotHub.selector);
        vm.prank(mallory);
        RecurringDelegate(eoa).pay(NATIVE, mallory, 1 ether);
        assertEq(eoa.balance, 10 ether);
    }

    function test_DelegatedAccountStillReceivesEth() public {
        _delegateEoa();
        vm.deal(mallory, 1 ether);
        vm.prank(mallory);
        (bool ok,) = eoa.call{value: 1 ether}("");
        assertTrue(ok);
    }

    function test_PayerSwitchesMode() public {
        _delegateEoa();
        usdc.mint(eoa, 1_000e6); // no approval: Allowance mode will fail
        uint256 id = _plan(org, eoa, address(usdc), AMOUNT, 15, ALLOWANCE);
        _drain();
        assertEq(uint8(_status(id)), uint8(RecurringPayments.Status.Failed));

        vm.startPrank(eoa);
        hub.setMode(id, D7702);
        hub.resumePlan(id);
        vm.stopPrank();
        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT);
    }

    function test_GasBurningPayeeDoesNotBlockOthers() public {
        _delegateEoa();
        vm.deal(eoa, 10 ether);
        GasBurner burner = new GasBurner();

        uint256 bad = _plan(address(burner), eoa, NATIVE, 1 ether, 15, D7702);
        _plan(org, eoa, NATIVE, 1 ether, 15, D7702);

        _drain();
        assertEq(uint8(_status(bad)), uint8(RecurringPayments.Status.Failed));
        assertEq(address(burner).balance, 0);
        assertEq(org.balance, 1 ether, "the good plan in the same chunk was paid");
    }

    function test_ReentrantPayeeIsBlocked() public {
        _delegateEoa();
        vm.deal(eoa, 10 ether);
        Reenterer attacker = new Reenterer(hub);
        uint256 id = _plan(address(attacker), eoa, NATIVE, 1 ether, 15, D7702);

        _drain();
        assertEq(address(attacker).balance, 0);
        assertEq(uint8(_status(id)), uint8(RecurringPayments.Status.Failed));
    }

    function test_RedelegatingAwayStopsPayments() public {
        _delegateEoa();
        vm.deal(eoa, 10 ether);
        uint256 id = _plan(org, eoa, NATIVE, 1 ether, 15, D7702);

        // The payer clears the delegation (delegating to address(0) restores a plain EOA).
        vm.signAndAttachDelegation(address(0), eoaKey);
        (bool ok,) = eoa.call("");
        require(ok);

        _drain();
        assertEq(org.balance, 0);
        assertEq(uint8(_status(id)), uint8(RecurringPayments.Status.Failed));
    }
}
