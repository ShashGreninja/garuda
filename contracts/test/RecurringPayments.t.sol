// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {Pausable} from "@openzeppelin/contracts/utils/Pausable.sol";
import {RecurringPayments} from "../src/RecurringPayments.sol";
import {Base} from "./Base.t.sol";

/// Allowance mode (approve once, contract pulls) plus everything that doesn't depend on the mode.
contract RecurringPaymentsTest is Base {
    // ---------------- Happy path ----------------

    function test_CustomInterval_ChargesOncePerPeriod() public {
        _fundAndApprove(alice, 1_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 20, ALLOWANCE);
        uint32 day0 = _today();

        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT, "first charge on day 0");

        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT, "no second charge the same day");

        _skipDays(19);
        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT, "not due on day 19");

        _skipDays(1);
        _drain();
        assertEq(usdc.balanceOf(org), 2 * AMOUNT, "charged on day 20");
        assertEq(hub.getPlan(id).periodDay, day0 + 40);
    }

    function test_ProposalIsNeverChargedUntilAccepted() public {
        _fundAndApprove(alice, 1_000e6);
        vm.prank(org);
        uint256 id = hub.propose(alice, address(usdc), AMOUNT, 15, _today());
        _drain();
        _skipDays(30);
        _drain();
        assertEq(usdc.balanceOf(org), 0);
        assertEq(uint8(_status(id)), uint8(RecurringPayments.Status.Proposed));
    }

    function test_FirstDueDayInFuture() public {
        _fundAndApprove(alice, 1_000e6);
        vm.prank(org);
        uint256 id = hub.propose(alice, address(usdc), AMOUNT, 15, _today() + 5);
        vm.prank(alice);
        hub.accept(id, ALLOWANCE);

        _skipDays(4);
        _drain();
        assertEq(usdc.balanceOf(org), 0);
        _skipDays(1);
        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT);
    }

    // ---------------- Who can do what ----------------

    function test_OnlyPayerCanAccept() public {
        vm.prank(org);
        uint256 id = hub.propose(alice, address(usdc), AMOUNT, 15, _today());
        vm.expectRevert(RecurringPayments.NotPayer.selector);
        vm.prank(mallory);
        hub.accept(id, ALLOWANCE);
        vm.expectRevert(RecurringPayments.NotPayer.selector);
        vm.prank(org);
        hub.accept(id, ALLOWANCE);
    }

    function test_StrangersCannotTouchPlans() public {
        _fundAndApprove(alice, 1_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 15, ALLOWANCE);

        vm.startPrank(mallory);
        vm.expectRevert(RecurringPayments.NotPayer.selector);
        hub.pausePlan(id);
        vm.expectRevert(RecurringPayments.NotPayer.selector);
        hub.resumePlan(id);
        vm.expectRevert(RecurringPayments.NotPayer.selector);
        hub.setMode(id, D7702);
        vm.expectRevert(RecurringPayments.NotPayerOrPayee.selector);
        hub.cancelPlan(id);
        vm.stopPrank();

        // The payee can't pause or change the mode either, only cancel.
        vm.expectRevert(RecurringPayments.NotPayer.selector);
        vm.prank(org);
        hub.pausePlan(id);
    }

    function test_ProposeValidation() public {
        uint32 t = _today();
        vm.startPrank(org);

        vm.expectRevert(RecurringPayments.BadPayer.selector);
        hub.propose(org, address(usdc), AMOUNT, 15, t);
        vm.expectRevert(RecurringPayments.BadPayer.selector);
        hub.propose(address(0), address(usdc), AMOUNT, 15, t);

        vm.expectRevert(RecurringPayments.BadToken.selector);
        hub.propose(alice, address(0xBEEF), AMOUNT, 15, t);

        vm.expectRevert(RecurringPayments.BadAmount.selector);
        hub.propose(alice, address(usdc), 0, 15, t);
        vm.expectRevert(RecurringPayments.BadAmount.selector);
        hub.propose(alice, address(usdc), MAX_TOKEN + 1, 15, t);
        vm.expectRevert(RecurringPayments.BadAmount.selector);
        hub.propose(alice, NATIVE, MAX_ETH + 1, 15, t);

        vm.expectRevert(RecurringPayments.BadInterval.selector);
        hub.propose(alice, address(usdc), AMOUNT, 0, t);
        vm.expectRevert(RecurringPayments.BadInterval.selector);
        hub.propose(alice, address(usdc), AMOUNT, 366, t);

        vm.expectRevert(RecurringPayments.BadFirstDueDay.selector);
        hub.propose(alice, address(usdc), AMOUNT, 15, t - 1);
        vm.expectRevert(RecurringPayments.BadFirstDueDay.selector);
        hub.propose(alice, address(usdc), AMOUNT, 15, t + 366);

        // Edges that are allowed.
        hub.propose(alice, address(usdc), MAX_TOKEN, 1, t);
        hub.propose(alice, address(usdc), AMOUNT, 365, t + 365);
        vm.stopPrank();
    }

    function test_NativeEthRequires7702() public {
        vm.prank(org);
        uint256 id = hub.propose(alice, NATIVE, 1 ether, 15, _today());
        vm.expectRevert(RecurringPayments.NativeNeeds7702.selector);
        vm.prank(alice);
        hub.accept(id, ALLOWANCE);
        vm.expectRevert(RecurringPayments.BadMode.selector);
        vm.prank(alice);
        hub.accept(id, RecurringPayments.Mode.Unset);
    }

    // ---------------- Pause / resume / cancel ----------------

    function test_PauseResumeCancel() public {
        _fundAndApprove(alice, 1_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 20, ALLOWANCE);
        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT);

        vm.prank(alice);
        hub.pausePlan(id);
        _skipDays(20);
        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT, "paused: not charged");

        vm.prank(alice);
        hub.resumePlan(id);
        _drain();
        assertEq(usdc.balanceOf(org), 2 * AMOUNT, "resumed on a billing day: charged");

        vm.prank(org); // the payee may cancel too
        hub.cancelPlan(id);
        _skipDays(20);
        _drain();
        assertEq(usdc.balanceOf(org), 2 * AMOUNT, "cancelled: not charged");

        vm.expectRevert(
            abi.encodeWithSelector(RecurringPayments.BadStatus.selector, RecurringPayments.Status.Cancelled)
        );
        vm.prank(alice);
        hub.resumePlan(id);
    }

    function test_ResumeSkipsMissedPeriods() public {
        _fundAndApprove(alice, 10_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 10, ALLOWANCE);
        uint32 day0 = _today();
        _drain();

        vm.prank(alice);
        hub.pausePlan(id);
        _skipDays(35); // periods day 10, 20, 30 missed
        vm.prank(alice);
        hub.resumePlan(id);
        assertEq(hub.getPlan(id).periodDay, day0 + 40, "next charge back on the 10-day rhythm");

        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT, "no lump charge for missed periods");
    }

    function test_PauseResumeSameDayDoesNotDoubleCharge() public {
        _fundAndApprove(alice, 1_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 15, ALLOWANCE);
        vm.startPrank(alice);
        hub.pausePlan(id);
        hub.resumePlan(id);
        vm.stopPrank();
        assertEq(hub.calendarSize(_today()), 2, "one stale entry plus one live entry");

        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT, "charged once");
    }

    // ---------------- Failures and retries ----------------

    function test_FailedPaymentDoesNotBlockOthers() public {
        address bob = makeAddr("bob");
        address carol = makeAddr("carol");
        _fundAndApprove(alice, 1_000e6);
        vm.prank(bob); // approved, but the wallet is empty
        usdc.approve(address(hub), type(uint256).max);
        _fundAndApprove(carol, 1_000e6);

        _plan(org, alice, address(usdc), AMOUNT, 20, ALLOWANCE);
        uint256 b = _plan(org, bob, address(usdc), AMOUNT, 20, ALLOWANCE);
        _plan(org, carol, address(usdc), AMOUNT, 20, ALLOWANCE);
        uint32 day0 = _today();

        _drain();
        assertEq(usdc.balanceOf(org), 2 * AMOUNT, "alice and carol paid");
        RecurringPayments.Plan memory p = hub.getPlan(b);
        assertEq(uint8(p.status), uint8(RecurringPayments.Status.Failed));
        assertEq(p.failCount, 1);
        assertEq(p.scheduledDay, day0 + 1, "retry tomorrow");

        usdc.mint(bob, AMOUNT);
        _skipDays(1);
        _drain();
        assertEq(usdc.balanceOf(org), 3 * AMOUNT, "retry succeeded");
        p = hub.getPlan(b);
        assertEq(uint8(p.status), uint8(RecurringPayments.Status.Active));
        assertEq(p.failCount, 0);
        assertEq(p.periodDay, day0 + 20, "keeps its original rhythm");
    }

    function test_RetriesStopAfterMaxThenResume() public {
        address bob = makeAddr("bob");
        vm.prank(bob);
        usdc.approve(address(hub), type(uint256).max);
        uint256 id = _plan(org, bob, address(usdc), AMOUNT, 20, ALLOWANCE);
        uint32 day0 = _today();

        _drain(); // attempt 1
        for (uint256 i; i < hub.MAX_RETRIES(); ++i) {
            _skipDays(1);
            _drain(); // retries
        }
        RecurringPayments.Plan memory p = hub.getPlan(id);
        assertEq(uint8(p.status), uint8(RecurringPayments.Status.Failed));
        assertEq(p.failCount, hub.MAX_RETRIES() + 1);
        assertEq(p.scheduledDay, 0, "no more automatic retries");

        _skipDays(30); // day0 + 33
        usdc.mint(bob, 1_000e6);
        _drain();
        assertEq(usdc.balanceOf(org), 0, "waits for the payer");

        vm.prank(bob);
        hub.resumePlan(id);
        assertEq(hub.getPlan(id).periodDay, day0 + 40);
        _skipDays(7);
        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT);
    }

    function test_RevokedApprovalFails() public {
        _fundAndApprove(alice, 1_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 20, ALLOWANCE);
        vm.prank(alice);
        usdc.approve(address(hub), 0);
        _drain();
        assertEq(uint8(_status(id)), uint8(RecurringPayments.Status.Failed));
        assertEq(usdc.balanceOf(org), 0);
    }

    function test_CapLoweredAfterAcceptBlocksCharge() public {
        _fundAndApprove(alice, 1_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 20, ALLOWANCE);
        vm.prank(admin);
        hub.setMaxAmount(address(usdc), AMOUNT - 1);
        _drain();
        assertEq(usdc.balanceOf(org), 0);
        assertEq(uint8(_status(id)), uint8(RecurringPayments.Status.Failed));
    }

    // ---------------- Chunking and the calendar ----------------

    function test_ChunksOf50() public {
        for (uint256 i; i < 120; ++i) {
            address payer = address(uint160(0x10000 + i));
            _fundAndApprove(payer, AMOUNT);
            _plan(org, payer, address(usdc), AMOUNT, 30, ALLOWANCE);
        }
        (uint256 n1, bool more1) = hub.processDue(50);
        (uint256 n2, bool more2) = hub.processDue(50);
        (uint256 n3, bool more3) = hub.processDue(50);
        assertEq(n1, 50);
        assertTrue(more1);
        assertEq(n2, 50);
        assertTrue(more2);
        assertEq(n3, 20);
        assertFalse(more3);
        assertFalse(hub.pendingWork());
        assertEq(usdc.balanceOf(org), 120 * uint256(AMOUNT));
    }

    function test_ChunkSizeIsCapped() public {
        for (uint256 i; i < 60; ++i) {
            address payer = address(uint160(0x10000 + i));
            _fundAndApprove(payer, AMOUNT);
            _plan(org, payer, address(usdc), AMOUNT, 30, ALLOWANCE);
        }
        (uint256 n,) = hub.processDue(1_000);
        assertEq(n, hub.MAX_CHUNK());
        (n,) = hub.processDue(0);
        assertEq(n, 10);
    }

    function test_OnlyDuePlansAreVisited() public {
        _fundAndApprove(alice, 10_000e6);
        vm.startPrank(org);
        for (uint256 i; i < 30; ++i) {
            hub.propose(alice, address(usdc), AMOUNT, 30, _today() + 10); // all due in 10 days
        }
        vm.stopPrank();
        vm.startPrank(alice);
        for (uint256 id = 1; id <= 30; ++id) {
            hub.accept(id, ALLOWANCE);
        }
        vm.stopPrank();

        (uint256 n, bool more) = hub.processDue(50);
        assertEq(n, 0, "nothing due today, nothing touched");
        assertFalse(more);
    }

    function test_NoBacklogChargeAfterLongGap() public {
        _fundAndApprove(alice, 10_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 7, ALLOWANCE);
        uint32 day0 = _today();
        _drain();

        _skipDays(30); // nobody ran the bot for 30 days
        _drain();
        assertEq(usdc.balanceOf(org), 2 * AMOUNT, "one charge, not four");
        assertEq(hub.getPlan(id).periodDay, day0 + 35);
    }

    // ---------------- Safety switches and attacks ----------------

    function test_GlobalPause() public {
        _fundAndApprove(alice, 1_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 20, ALLOWANCE);
        vm.prank(admin);
        hub.pauseAll();

        assertFalse(hub.pendingWork());
        vm.expectRevert(Pausable.EnforcedPause.selector);
        hub.processDue(50);
        vm.expectRevert(Pausable.EnforcedPause.selector);
        vm.prank(org);
        hub.propose(alice, address(usdc), AMOUNT, 20, _today());

        // Payers can still pause (and cancel) during an emergency.
        vm.prank(alice);
        hub.pausePlan(id);

        vm.prank(admin);
        hub.unpauseAll();
        vm.prank(alice);
        hub.resumePlan(id);
        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT);
    }

    function test_AdminOnly() public {
        vm.startPrank(mallory);
        vm.expectRevert(abi.encodeWithSelector(Ownable.OwnableUnauthorizedAccount.selector, mallory));
        hub.pauseAll();
        vm.expectRevert(abi.encodeWithSelector(Ownable.OwnableUnauthorizedAccount.selector, mallory));
        hub.setMaxAmount(address(usdc), type(uint128).max);
        vm.stopPrank();

        vm.expectRevert(RecurringPayments.RenounceDisabled.selector);
        vm.prank(admin);
        hub.renounceOwnership();
    }

    /// A caller who sends too little gas must not be able to get good payments marked as failed.
    function test_LowGasCallRevertsInsteadOfMarkingFailed() public {
        _fundAndApprove(alice, 1_000e6);
        uint256 id = _plan(org, alice, address(usdc), AMOUNT, 20, ALLOWANCE);

        vm.expectRevert(RecurringPayments.InsufficientGas.selector);
        hub.processDue{gas: 150_000}(50);

        assertEq(uint8(_status(id)), uint8(RecurringPayments.Status.Active));
        assertEq(hub.getPlan(id).failCount, 0);
        _drain();
        assertEq(usdc.balanceOf(org), AMOUNT);
    }

    function test_PendingWork() public {
        assertFalse(hub.pendingWork());
        _fundAndApprove(alice, 1_000e6);
        _plan(org, alice, address(usdc), AMOUNT, 20, ALLOWANCE);
        assertTrue(hub.pendingWork());
        _drain();
        assertFalse(hub.pendingWork());
        _skipDays(1);
        assertTrue(hub.pendingWork(), "cursor must move to the new day");
        _drain();
        assertFalse(hub.pendingWork());
    }

    // ---------------- Fuzz ----------------

    /// Processing every day for `elapsed` days charges exactly one payment per billing period.
    function testFuzz_ExactlyOneChargePerPeriod(uint16 interval, uint16 elapsed) public {
        interval = uint16(bound(interval, 1, 365));
        elapsed = uint16(bound(elapsed, 0, 400));
        _fundAndApprove(alice, uint256(AMOUNT) * 500);
        _plan(org, alice, address(usdc), AMOUNT, interval, ALLOWANCE);

        for (uint256 d; d <= elapsed; ++d) {
            if (d > 0) _skipDays(1);
            _drain();
        }
        assertEq(usdc.balanceOf(org), uint256(AMOUNT) * (elapsed / interval + 1));
    }

    /// Processing on random, irregular days never charges more than the number of periods passed.
    function testFuzz_NeverOvercharges(uint16 interval, uint8[20] calldata gaps) public {
        interval = uint16(bound(interval, 1, 60));
        _fundAndApprove(alice, uint256(AMOUNT) * 1_000);
        _plan(org, alice, address(usdc), AMOUNT, interval, ALLOWANCE);

        uint256 elapsed;
        _drain();
        for (uint256 i; i < gaps.length; ++i) {
            uint256 gap = bound(gaps[i], 0, 40);
            elapsed += gap;
            _skipDays(gap);
            _drain();
        }
        assertLe(usdc.balanceOf(org), uint256(AMOUNT) * (elapsed / interval + 1));
    }
}
