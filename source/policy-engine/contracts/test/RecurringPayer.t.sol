// tier: unit
// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Vm} from "./Batch.t.sol";
import {RecurringPayer} from "../src/RecurringPayer.sol";
import {MandateLib} from "../src/MandateLib.sol";

/// A payee that refuses ETH.
contract Refuser {
    receive() external payable {
        revert();
    }
}

contract RecurringPayerTest {
    Vm constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));

    address constant EXEC = address(0xE0E0);
    address constant A = address(0xA11CE);
    address constant B = address(0xB0B);
    uint256 constant FIRST = 1_000_001;

    RecurringPayer p;

    receive() external payable {}

    function eq(uint256 a, uint256 b) internal pure {
        require(a == b, "not equal");
    }

    function at(uint32 d) internal {
        vm.warp(uint256(d) * 1 days + 12 hours);
    }

    function mandate(address payee, uint128 amount, uint32 start, uint32 every, uint32 count)
        internal
        pure
        returns (MandateLib.Mandate memory)
    {
        return MandateLib.Mandate(payee, amount, amount, start, every, count, 0, false, false);
    }

    function terms(uint8 align, bool skip) internal pure returns (RecurringPayer.Terms memory) {
        return RecurringPayer.Terms(align, skip);
    }

    function ids(uint256 a) internal pure returns (uint256[] memory l) {
        l = new uint256[](1);
        l[0] = a;
    }

    function ids(uint256 a, uint256 b) internal pure returns (uint256[] memory l) {
        l = new uint256[](2);
        (l[0], l[1]) = (a, b);
    }

    /// A payer with mandates paying A 1 ether weekly (4 times) and B 2 ether daily (3 times),
    /// both from day 1000, with `deposit` in it.
    function setUpWith(uint256 deposit, RecurringPayer.Terms memory t) internal {
        at(1000);
        MandateLib.Mandate[] memory list = new MandateLib.Mandate[](2);
        list[0] = mandate(A, 1 ether, 1000, 7, 4);
        list[1] = mandate(B, 2 ether, 1000, 1, 3);
        vm.deal(address(this), deposit);
        p = new RecurringPayer{value: deposit}(EXEC, list, t);
    }

    function test_ids_start_at_first_id_and_the_deposit_is_held() public {
        setUpWith(10 ether, terms(0, false));
        eq(p.next(), FIRST + 1);
        MandateLib.Mandate[] memory more = new MandateLib.Mandate[](1);
        more[0] = mandate(A, 1, 1000, 1, 1);
        eq(p.addMandates(more, terms(0, false)), FIRST + 2);
        eq(address(p).balance, 10 ether);
        eq(p.mandate(FIRST + 1).amount, 2 ether);
        vm.expectRevert(abi.encodeWithSelector(RecurringPayer.UnknownMandate.selector, 1));
        p.mandate(1);
    }

    function test_only_the_owner_manages() public {
        setUpWith(1 ether, terms(0, false));
        MandateLib.Mandate[] memory list = new MandateLib.Mandate[](1);
        list[0] = mandate(A, 1, 1000, 1, 1);
        address[2] memory others = [EXEC, A];
        for (uint256 i; i < 2; ++i) {
            vm.prank(others[i]);
            vm.expectRevert(RecurringPayer.NotOwner.selector);
            p.addMandates(list, terms(0, false));
            vm.prank(others[i]);
            vm.expectRevert(RecurringPayer.NotOwner.selector);
            p.withdraw(1);
            vm.prank(others[i]);
            vm.expectRevert(RecurringPayer.NotOwner.selector);
            p.setExecutor(others[i]);
            vm.prank(others[i]);
            vm.expectRevert(RecurringPayer.NotOwner.selector);
            p.pause(FIRST);
            vm.prank(others[i]);
            vm.expectRevert(RecurringPayer.NotOwner.selector);
            p.cancel(FIRST);
        }
    }

    function test_bad_terms_and_mandates_are_refused() public {
        setUpWith(0, terms(0, false));
        MandateLib.Mandate[] memory list = new MandateLib.Mandate[](1);
        list[0] = mandate(A, 1, 1000, 1, 1);
        vm.expectRevert(RecurringPayer.BadTerms.selector);
        p.addMandates(list, terms(32, false));
        vm.expectRevert(RecurringPayer.BadTerms.selector);
        new RecurringPayer(EXEC, list, terms(32, false));
        list[0] = mandate(A, 1, 1000, 1, 1001);
        vm.expectRevert(abi.encodeWithSelector(RecurringPayer.BadMandate.selector, 0));
        p.addMandates(list, terms(0, false));
    }

    function test_only_the_executor_or_owner_runs() public {
        setUpWith(10 ether, terms(0, false));
        vm.prank(A);
        vm.expectRevert(RecurringPayer.NotRunner.selector);
        p.runDue(ids(FIRST));
        vm.prank(EXEC);
        p.runDue(ids(FIRST));
        eq(A.balance, 1 ether);
        p.runDue(ids(FIRST + 1)); // the owner may run too
        eq(B.balance, 2 ether);
    }

    function test_a_run_pays_only_due_cycles_once() public {
        setUpWith(100 ether, terms(0, false));
        vm.startPrank(EXEC);
        p.runDue(ids(FIRST, FIRST + 1));
        p.runDue(ids(FIRST, FIRST + 1)); // nothing new due
        eq(A.balance, 1 ether);
        eq(B.balance, 2 ether);
        at(1002);
        p.runDue(ids(FIRST, FIRST + 1));
        eq(A.balance, 1 ether);
        eq(B.balance, 6 ether); // days 1001 and 1002
        at(1100);
        p.runDue(ids(FIRST, FIRST + 1));
        eq(A.balance, 4 ether); // the count holds
        eq(B.balance, 6 ether);
        eq(address(p).balance, 90 ether);
        vm.stopPrank();
    }

    function test_one_event_per_cycle_with_its_due_day() public {
        setUpWith(100 ether, terms(0, false));
        at(1014);
        vm.recordLogs();
        vm.prank(EXEC);
        p.runDue(ids(FIRST));
        Vm.Log[] memory logs = vm.getRecordedLogs();
        eq(logs.length, 3);
        for (uint256 i; i < 3; ++i) {
            require(logs[i].topics[0] == RecurringPayer.CyclePaid.selector, "not CyclePaid");
            (uint32 cycle, uint32 due, uint256 amount) = abi.decode(logs[i].data, (uint32, uint32, uint256));
            eq(cycle, i);
            eq(due, 1000 + 7 * i);
            eq(amount, 1 ether);
        }
    }

    function test_a_short_deposit_pays_what_it_can_and_reports_the_rest() public {
        setUpWith(3 ether, terms(0, false));
        at(1002);
        vm.recordLogs();
        vm.prank(EXEC);
        p.runDue(ids(FIRST + 1, FIRST)); // B's 3 cycles want 6 ether
        Vm.Log[] memory logs = vm.getRecordedLogs();
        eq(B.balance, 2 ether);
        eq(A.balance, 1 ether);
        eq(p.mandate(FIRST + 1).paid, 1);
        require(logs[1].topics[0] == RecurringPayer.CycleUnpaid.selector, "not CycleUnpaid");
        (uint32 cycle,, uint8 reason) = abi.decode(logs[1].data, (uint32, uint32, uint8));
        eq(cycle, 1);
        eq(reason, p.SHORT());
        // A top-up lets the next run catch up.
        vm.deal(address(this), 10 ether);
        (bool ok,) = address(p).call{value: 10 ether}("");
        require(ok);
        vm.prank(EXEC);
        p.runDue(ids(FIRST + 1));
        eq(B.balance, 6 ether);
    }

    function test_a_refusing_payee_does_not_stop_the_run() public {
        at(1000);
        p = new RecurringPayer(EXEC, new MandateLib.Mandate[](0), terms(0, false));
        Refuser r = new Refuser();
        MandateLib.Mandate[] memory list = new MandateLib.Mandate[](2);
        list[0] = mandate(address(r), 1 ether, 1000, 1, 2);
        list[1] = mandate(A, 1 ether, 1000, 1, 2);
        vm.deal(address(this), 5 ether);
        p.addMandates{value: 5 ether}(list, terms(0, false));
        vm.prank(EXEC);
        p.runDue(ids(FIRST, FIRST + 1));
        eq(p.mandate(FIRST).paid, 0);
        eq(A.balance, 1 ether);
        eq(address(p).balance, 4 ether);
    }

    function test_align_days_pays_cycles_early() public {
        setUpWith(100 ether, terms(3, false));
        at(1004); // A's cycle 1 is due on 1007, within 3 days
        vm.prank(EXEC);
        p.runDue(ids(FIRST));
        eq(A.balance, 2 ether);
        (uint32 cycles,) = p.dueNow(FIRST);
        eq(cycles, 0);
    }

    function test_skip_missed_pays_only_the_latest_overdue_cycle() public {
        setUpWith(100 ether, terms(0, true));
        at(1015); // A's cycles 0, 1 and 2 are due
        (uint32 cycles, uint256 amount) = p.dueNow(FIRST);
        eq(cycles, 1);
        eq(amount, 1 ether);
        vm.prank(EXEC);
        p.runDue(ids(FIRST));
        eq(A.balance, 1 ether);
        eq(p.mandate(FIRST).paid, 3);
    }

    function test_paused_and_cancelled_mandates_are_skipped() public {
        setUpWith(100 ether, terms(0, false));
        p.pause(FIRST);
        p.cancel(FIRST + 1);
        at(1010);
        vm.prank(EXEC);
        p.runDue(ids(FIRST, FIRST + 1));
        eq(A.balance + B.balance, 0);
        p.resume(FIRST, false); // cycles 0 and 1 fell due while paused
        vm.prank(EXEC);
        p.runDue(ids(FIRST));
        eq(A.balance, 0);
        at(1014);
        vm.prank(EXEC);
        p.runDue(ids(FIRST));
        eq(A.balance, 1 ether);
    }

    function test_the_owner_withdraws_and_replaces_the_executor() public {
        setUpWith(10 ether, terms(0, false));
        uint256 before = address(this).balance;
        p.withdraw(4 ether);
        eq(address(this).balance, before + 4 ether);
        p.setExecutor(address(0));
        vm.prank(EXEC);
        vm.expectRevert(RecurringPayer.NotRunner.selector);
        p.runDue(ids(FIRST));
    }

    /// Gas of `runDue` from the executor, for the engine's run budget (RUN_* in autopay.rs).
    function test_run_gas() public {
        setUpWith(100 ether, terms(0, false));
        at(1001);
        vm.deal(A, 1); // payees that exist already
        vm.deal(B, 1);
        vm.prank(EXEC);
        uint256 g = gasleft();
        p.runDue(ids(FIRST)); // one mandate, one cycle
        uint256 one = g - gasleft();
        vm.prank(EXEC);
        g = gasleft();
        p.runDue(ids(FIRST + 1)); // one mandate, two cycles
        uint256 two = g - gasleft();
        // Measured 52 680 and 62 542 (solc 0.8.30); the engine budgets 60 000 + 15 000 a cycle.
        require(one < 60_000 && two - one < 15_000, "runDue costs more than the engine budgets");
    }

    function test_due_days_match_the_shared_library() public {
        at(1000);
        p = new RecurringPayer(EXEC, new MandateLib.Mandate[](0), terms(0, false));
        MandateLib.Mandate[] memory list = new MandateLib.Mandate[](1);
        uint32 jan31 = uint32(MandateLib.dayNumber(2027, 1, 31));
        list[0] = mandate(A, 1, jan31, 0, 3);
        p.addMandates(list, terms(0, false));
        eq(p.dueDay(FIRST, 1), MandateLib.dayNumber(2027, 2, 28));
        eq(p.dueDay(FIRST, 2), MandateLib.dayNumber(2027, 3, 31));
    }
}
