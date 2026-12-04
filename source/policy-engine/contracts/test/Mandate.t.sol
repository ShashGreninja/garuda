// tier: unit
// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Vm} from "./Batch.t.sol";
import {MandateExecutor} from "../src/MandateExecutor.sol";
import {MandateLib} from "../src/MandateLib.sol";

/// A payee contract that tries to collect again while being paid.
contract Greedy {
    MandateExecutor public wallet;
    uint256 public id;
    uint256 public reentered;

    function set(MandateExecutor w, uint256 i) external {
        (wallet, id) = (w, i);
    }

    function pull() external {
        wallet.collect(id);
    }

    receive() external payable {
        try wallet.collect(id) {
            reentered += 1;
        } catch {}
    }
}

contract MandateTest {
    Vm constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));

    uint256 constant KEY = 0xA11CE5EC;
    address constant A = address(0xA11CE);
    address constant B = address(0xB0B);

    MandateExecutor impl;
    address eoa;
    MandateExecutor w;

    function eq(uint256 a, uint256 b) internal pure {
        require(a == b, "not equal");
    }

    function day(uint256 y, uint256 m, uint256 d) internal pure returns (uint32) {
        return uint32(MandateLib.dayNumber(y, m, d));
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

    /// Delegates the test account to the executor and registers `list` as the account itself.
    function setUpWallet(MandateLib.Mandate[] memory list) internal returns (uint256 firstId) {
        impl = new MandateExecutor();
        eoa = vm.addr(KEY);
        vm.deal(eoa, 100 ether);
        vm.signAndAttachDelegation(address(impl), KEY);
        w = MandateExecutor(payable(eoa));
        vm.prank(eoa);
        firstId = w.addMandates(list);
    }

    function one(MandateLib.Mandate memory m) internal pure returns (MandateLib.Mandate[] memory list) {
        list = new MandateLib.Mandate[](1);
        list[0] = m;
    }

    function asSelf() internal {
        vm.prank(eoa);
    }

    // --- Registration and the account's own controls ---

    function test_only_the_account_adds_or_changes_mandates() public {
        uint32 s = day(2026, 12, 1);
        at(s);
        uint256 id = setUpWallet(one(mandate(A, 1 ether, s, 1, 3)));
        vm.expectRevert(MandateExecutor.NotSelf.selector);
        w.addMandates(one(mandate(B, 1 ether, s, 1, 3)));
        vm.expectRevert(MandateExecutor.NotSelf.selector);
        w.pause(id);
        vm.expectRevert(MandateExecutor.NotSelf.selector);
        w.cancel(id);
        vm.expectRevert(MandateExecutor.NotSelf.selector);
        w.cancelAll();
        vm.expectRevert(MandateExecutor.NotSelf.selector);
        impl.addMandates(one(mandate(B, 1 ether, s, 1, 3))); // the code alone holds nothing
    }

    function test_bad_mandates_are_refused() public {
        uint32 s = day(2026, 12, 1);
        setUpWallet(new MandateLib.Mandate[](0));
        MandateLib.Mandate memory over = mandate(A, 2, s, 1, 3);
        over.cap = 1;
        MandateLib.Mandate[4] memory bad =
            [over, mandate(A, 1, s, 1, 0), mandate(A, 1, s, 1, 1001), mandate(address(0), 1, s, 1, 1)];
        for (uint256 i; i < bad.length; ++i) {
            vm.expectRevert(abi.encodeWithSelector(MandateExecutor.BadMandate.selector, 0));
            asSelf();
            w.addMandates(one(bad[i]));
        }
    }

    function test_ids_continue_across_registrations() public {
        uint32 s = day(2026, 12, 1);
        MandateLib.Mandate[] memory two = new MandateLib.Mandate[](2);
        (two[0], two[1]) = (mandate(A, 1, s, 1, 1), mandate(B, 1, s, 1, 1));
        eq(setUpWallet(two), 1);
        asSelf();
        eq(w.addMandates(one(mandate(A, 2, s, 7, 1))), 3);
        eq(w.mandateCount(), 3);
        eq(w.mandate(3).amount, 2);
    }

    // --- Collecting ---

    function test_only_the_payee_collects() public {
        uint32 s = day(2026, 12, 1);
        at(s);
        uint256 id = setUpWallet(one(mandate(A, 1 ether, s, 1, 3)));
        vm.expectRevert(abi.encodeWithSelector(MandateExecutor.NotPayee.selector, id));
        w.collect(id);
        uint256[] memory ids = new uint256[](1);
        ids[0] = id;
        vm.prank(B);
        vm.expectRevert(abi.encodeWithSelector(MandateExecutor.NotPayee.selector, id));
        w.collectMany(ids);
        eq(eoa.balance, 100 ether);
    }

    function test_pays_only_due_cycles_up_to_the_count() public {
        uint32 s = day(2026, 12, 1);
        at(s - 1);
        uint256 id = setUpWallet(one(mandate(A, 1 ether, s, 1, 3)));
        vm.prank(A);
        vm.expectRevert(MandateExecutor.NothingDue.selector);
        w.collect(id); // before the start
        at(s);
        vm.prank(A);
        w.collect(id);
        eq(A.balance, 1 ether);
        vm.prank(A);
        vm.expectRevert(MandateExecutor.NothingDue.selector);
        w.collect(id); // the same day again
        at(s + 30);
        vm.prank(A);
        w.collect(id); // catch-up stops at the count
        eq(A.balance, 3 ether);
        eq(eoa.balance, 97 ether);
        eq(w.mandate(id).paid, 3);
    }

    function test_monthly_keeps_the_day_clamped_to_the_month() public {
        uint32 s = day(2026, 1, 31);
        at(s);
        uint256 id = setUpWallet(one(mandate(A, 1, s, MandateLib.MONTHLY, 3)));
        eq(w.dueDay(id, 1), day(2026, 2, 28));
        eq(w.dueDay(id, 2), day(2026, 3, 31));
        at(day(2026, 2, 28));
        vm.prank(A);
        w.collect(id);
        eq(A.balance, 2);
        at(day(2026, 3, 30));
        vm.prank(A);
        vm.expectRevert(MandateExecutor.NothingDue.selector);
        w.collect(id);
        at(day(2026, 3, 31));
        vm.prank(A);
        w.collect(id);
        eq(A.balance, 3);
    }

    function test_every_two_months_keeps_calendar_dates() public {
        uint32 s = day(2026, 1, 31);
        at(s);
        uint256 id = setUpWallet(one(mandate(A, 1, s, MandateLib.MONTHS_FLAG | 2, 5)));
        eq(w.dueDay(id, 1), day(2026, 3, 31));
        eq(w.dueDay(id, 2), day(2026, 5, 31));
        at(day(2026, 3, 30));
        vm.prank(A);
        w.collect(id);
        eq(w.mandate(id).paid, 1);
        at(day(2026, 3, 31));
        vm.prank(A);
        w.collect(id);
        eq(w.mandate(id).paid, 2);
    }

    /// The same numbers are asserted by the engine's `batch::mandate` tests: both sides
    /// compute the same due days (the engine logs the contract's, and plans with its own).
    function test_due_days_match_the_engine() public {
        uint32 s = 20_849; // 2027-01-31
        at(s);
        uint256 id = setUpWallet(one(mandate(A, 1, s, MandateLib.MONTHLY, 14)));
        eq(w.dueDay(id, 1), 20_877); // 2027-02-28
        eq(w.dueDay(id, 2), 20_908); // 2027-03-31
        eq(w.dueDay(id, 3), 20_938); // 2027-04-30
        eq(w.dueDay(id, 13), 21_243); // 2028-02-29
        uint256 wk = setUpWallet(one(mandate(A, 1, 20_788, 7, 6)));
        eq(w.dueDay(wk, 5), 20_823);
    }

    function test_one_event_per_cycle_with_its_due_day() public {
        uint32 s = day(2026, 12, 1);
        at(s);
        uint256 id = setUpWallet(one(mandate(A, 5, s, 7, 10)));
        at(s + 14);
        vm.recordLogs();
        vm.prank(A);
        w.collect(id);
        Vm.Log[] memory logs = vm.getRecordedLogs();
        bytes32 sig = keccak256("CyclePaid(uint256,address,uint32,uint32,uint256)");
        uint256 n;
        for (uint256 i; i < logs.length; ++i) {
            if (logs[i].topics[0] != sig) continue;
            require(logs[i].emitter == eoa, "logged by the account");
            eq(uint256(logs[i].topics[1]), id);
            eq(uint256(logs[i].topics[2]), uint256(uint160(A)));
            (uint32 cycle, uint32 due, uint256 amount) = abi.decode(logs[i].data, (uint32, uint32, uint256));
            eq(cycle, n);
            eq(due, s + 7 * n);
            eq(amount, 5);
            n += 1;
        }
        eq(n, 3);
    }

    function test_collect_many_pays_one_payees_mandates_together() public {
        uint32 s = day(2026, 12, 1);
        at(s);
        MandateLib.Mandate[] memory list = new MandateLib.Mandate[](3);
        (list[0], list[1], list[2]) = (mandate(A, 1, s, 1, 5), mandate(A, 10, s + 2, 1, 5), mandate(B, 100, s, 1, 5));
        setUpWallet(list);
        at(s + 1);
        uint256[] memory ids = new uint256[](2);
        (ids[0], ids[1]) = (1, 2);
        vm.prank(A);
        w.collectMany(ids); // mandate 2 has nothing due yet and is skipped
        eq(A.balance, 2);
        ids[1] = 3;
        vm.prank(A);
        vm.expectRevert(abi.encodeWithSelector(MandateExecutor.NotPayee.selector, 3));
        w.collectMany(ids);
    }

    function test_a_reentrant_payee_is_paid_once() public {
        uint32 s = day(2026, 12, 1);
        at(s);
        Greedy g = new Greedy();
        uint256 id = setUpWallet(one(mandate(address(g), 1 ether, s, 1, 5)));
        g.set(w, id);
        at(s + 2);
        g.pull();
        eq(address(g).balance, 3 ether);
        eq(g.reentered(), 0);
        eq(w.mandate(id).paid, 3);
    }

    // --- Pause, resume, cancel ---

    function test_paused_mandates_pay_nothing_and_resume_skips_missed() public {
        uint32 s = day(2026, 12, 1);
        at(s);
        uint256 id = setUpWallet(one(mandate(A, 1, s, 1, 10)));
        asSelf();
        w.pause(id);
        at(s + 3);
        vm.prank(A);
        vm.expectRevert(abi.encodeWithSelector(MandateExecutor.Inactive.selector, id));
        w.collect(id);
        (uint32 c,) = w.collectable(id);
        eq(c, 0);
        vm.recordLogs();
        asSelf();
        w.resume(id, false); // cycles 0..2 (due before today) are skipped
        Vm.Log[] memory logs = vm.getRecordedLogs();
        require(logs[0].topics[0] == keccak256("CyclesSkipped(uint256,uint32,uint32)"), "skip logged");
        (uint32 from, uint32 count) = abi.decode(logs[0].data, (uint32, uint32));
        eq(from, 0);
        eq(count, 3);
        vm.prank(A);
        w.collect(id);
        eq(A.balance, 1); // only today's cycle
    }

    function test_resume_can_pay_the_missed_cycles() public {
        uint32 s = day(2026, 12, 1);
        at(s);
        uint256 id = setUpWallet(one(mandate(A, 1, s, 1, 10)));
        asSelf();
        w.pause(id);
        at(s + 3);
        asSelf();
        w.resume(id, true);
        vm.prank(A);
        w.collect(id);
        eq(A.balance, 4);
    }

    function test_cancelled_mandates_are_gone_for_good() public {
        uint32 s = day(2026, 12, 1);
        at(s);
        MandateLib.Mandate[] memory list = new MandateLib.Mandate[](2);
        (list[0], list[1]) = (mandate(A, 1, s, 1, 10), mandate(B, 1, s, 1, 10));
        setUpWallet(list);
        asSelf();
        w.cancel(1);
        vm.prank(A);
        vm.expectRevert(abi.encodeWithSelector(MandateExecutor.Inactive.selector, 1));
        w.collect(1);
        asSelf();
        vm.expectRevert(abi.encodeWithSelector(MandateExecutor.Inactive.selector, 1));
        w.resume(1, true);
        asSelf();
        w.cancelAll();
        vm.prank(B);
        vm.expectRevert(abi.encodeWithSelector(MandateExecutor.Inactive.selector, 2));
        w.collect(2);
        eq(eoa.balance, 100 ether);
    }

    function test_delegated_account_still_receives_eth_and_nfts() public {
        setUpWallet(new MandateLib.Mandate[](0));
        vm.deal(address(this), 1 ether);
        (bool ok,) = eoa.call{value: 1 ether}("");
        require(ok, "refused ETH");
        require(w.onERC721Received(A, B, 1, "") == MandateExecutor.onERC721Received.selector, "721");
    }

    // --- Fuzz ---

    /// The closed-form "cycles due by day" matches counting due days one by one, and a
    /// collect pays exactly the cycles between the last collect and today.
    function testFuzz_collect_matches_a_reference(uint8 everyRaw, uint8 countRaw, uint16 firstGap, uint16 secondGap)
        public
    {
        uint32 every = uint32(everyRaw % 31); // 0 = monthly
        uint32 count = uint32(countRaw % 60) + 1;
        uint32 s = day(2026, 1, 1) + uint32(everyRaw) * 3;
        at(s);
        uint256 id = setUpWallet(one(mandate(A, 1, s, every, count)));
        MandateLib.Mandate memory m = w.mandate(id);
        uint32 d1 = s + uint32(firstGap % 800);
        uint32 d2 = d1 + uint32(secondGap % 800);
        uint256 paid;
        uint32[2] memory checkpoints = [d1, d2];
        for (uint256 k; k < 2; ++k) {
            uint32 d = checkpoints[k];
            uint256 expected;
            for (uint32 n; n < count; ++n) {
                if (MandateLib.due(m, n) <= d) expected = n + 1;
            }
            eq(MandateLib.dueBy(m, d), expected);
            at(d);
            if (expected > paid) {
                vm.prank(A);
                w.collect(id);
            }
            paid = expected;
            eq(A.balance, paid);
        }
    }
}
