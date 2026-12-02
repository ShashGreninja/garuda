// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {MandateExecutor} from "audited/MandateExecutor.sol";
import {MandateLib} from "audited/MandateLib.sol";
import {RecurringPayer} from "audited/RecurringPayer.sol";
import {BatchPayer} from "audited/BatchPayer.sol";
import {BatchExecutor} from "audited/BatchExecutor.sol";

interface Vm {
    function deal(address who, uint256 wei_) external;
    function prank(address sender) external;
    function warp(uint256 timestamp) external;
    function etch(address who, bytes calldata code) external;
    function expectRevert() external;
    function assume(bool condition) external;
}

/// Exposes the library's internal functions.
contract Lib {
    function due(MandateLib.Mandate memory m, uint32 n) external pure returns (uint32) {
        return MandateLib.due(m, n);
    }

    function dueBy(MandateLib.Mandate memory m, uint32 day) external pure returns (uint32) {
        return MandateLib.dueBy(m, day);
    }
}

/// A payee contract that tries to collect again (or run again) from inside the transfer.
contract Reenter {
    address public target;
    bytes public again;
    uint256 public hits;

    function arm(address t, bytes calldata d) external {
        target = t;
        again = d;
    }

    function collect(uint256 id) external {
        MandateExecutor(payable(target)).collect(id);
    }

    receive() external payable {
        hits++;
        if (hits == 1 && target != address(0)) {
            (bool ok,) = target.call(again);
            ok;
        }
    }
}

contract S09Test {
    Vm constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));
    uint32 constant DAY0 = 20_000; // 2024-10-04
    address constant ACCOUNT = address(0xA11CE0);
    address constant PAYEE = address(0xB0B0);
    MandateExecutor impl;
    Lib lib;

    function setUp() public {
        impl = new MandateExecutor();
        lib = new Lib();
        // EIP-7702 delegation designator: ACCOUNT's code points at the MandateExecutor.
        vm.etch(ACCOUNT, abi.encodePacked(hex"ef0100", address(impl)));
        vm.deal(ACCOUNT, 1_000_000 ether);
        vm.warp(uint256(DAY0) * 1 days);
    }

    function _m(address payee, uint128 amount, uint32 start, uint32 every, uint32 count)
        internal
        pure
        returns (MandateLib.Mandate[] memory l)
    {
        l = new MandateLib.Mandate[](1);
        l[0] = MandateLib.Mandate(payee, amount, amount, start, every, count, 0, false, false);
    }

    function _every(uint32 kind, uint32 v) internal pure returns (uint32) {
        if (kind % 3 == 0) return 0; // monthly
        if (kind % 3 == 1) return 1 + v % 400; // days
        return MandateLib.MONTHS_FLAG | (1 + v % 24); // several months
    }

    /// 7702.1 / SC01.1: nobody but the account itself manages its mandates.
    function testFuzz_strangerCannotManage(address caller) public {
        vm.assume(caller != ACCOUNT);
        vm.prank(ACCOUNT);
        MandateExecutor(payable(ACCOUNT)).addMandates(_m(PAYEE, 1 ether, DAY0, 30, 3));
        MandateExecutor a = MandateExecutor(payable(ACCOUNT));
        vm.prank(caller);
        vm.expectRevert();
        a.addMandates(_m(caller, 1 ether, DAY0, 1, 1));
        vm.prank(caller);
        vm.expectRevert();
        a.cancel(1);
        vm.prank(caller);
        vm.expectRevert();
        a.pause(1);
        vm.prank(caller);
        vm.expectRevert();
        a.cancelAll();
    }

    /// SC01.1: only the payee collects; SC03.1: never more than the due cycles, never past count.
    function testFuzz_collectPaysOnlyDue(address caller, uint32 kind, uint32 v, uint32 count, uint16 later, uint64 amt)
        public
    {
        vm.assume(caller != PAYEE && caller != ACCOUNT && uint160(caller) > 0x10);
        count = 1 + count % 50;
        uint128 amount = uint128(1 + amt % 1 ether);
        uint32 every = _every(kind, v);
        vm.prank(ACCOUNT);
        MandateExecutor(payable(ACCOUNT)).addMandates(_m(PAYEE, amount, DAY0, every, count));
        vm.warp(uint256(DAY0 + later % 5000) * 1 days);
        vm.prank(caller);
        vm.expectRevert();
        MandateExecutor(payable(ACCOUNT)).collect(1);

        MandateLib.Mandate memory m = _m(PAYEE, amount, DAY0, every, count)[0];
        uint32 today = DAY0 + later % 5000;
        uint256 n;
        for (uint32 c; c < count; ++c) {
            if (lib.due(m, c) <= today) n++;
        }
        uint256 before = PAYEE.balance;
        vm.prank(PAYEE);
        (bool ok,) = ACCOUNT.call(abi.encodeCall(MandateExecutor.collect, (1)));
        require(ok == (n > 0), "collect succeeded with nothing due, or failed with something due");
        require(PAYEE.balance - before == n * amount, "paid a different number of cycles than are due");
        vm.prank(PAYEE);
        (ok,) = ACCOUNT.call(abi.encodeCall(MandateExecutor.collect, (1)));
        require(!ok, "a second collect on the same day paid again");
    }

    /// SC03.2: dueBy is exactly the number of cycles whose due day is on or before `day`.
    function testFuzz_dueByMatchesDue(uint32 kind, uint32 v, uint32 count, uint32 start, uint32 off) public view {
        count = 1 + count % 120;
        start = 3653 + start % 40_000; // 1980 .. 2089
        uint32 every = _every(kind, v);
        MandateLib.Mandate memory m = _m(PAYEE, 1, start, every, count)[0];
        uint32 day = start + off % 20_000;
        uint32 want;
        uint32 last;
        for (uint32 c; c < count; ++c) {
            uint32 d = lib.due(m, c);
            require(c == 0 || d > last, "due days are not strictly increasing");
            last = d;
            if (d <= day) want++;
        }
        require(lib.dueBy(m, day) == want, "dueBy disagrees with due");
    }

    /// SC05.1: a payee contract re-entering collect from its receive() gets nothing extra.
    function testFuzz_reentrantCollect(uint16 later) public {
        Reenter r = new Reenter();
        vm.prank(ACCOUNT);
        MandateExecutor(payable(ACCOUNT)).addMandates(_m(address(r), 1 ether, DAY0, 1, 100));
        r.arm(ACCOUNT, abi.encodeCall(MandateExecutor.collect, (1)));
        uint32 today = DAY0 + later % 200;
        vm.warp(uint256(today) * 1 days);
        r.collect(1);
        uint256 cycles = today - DAY0 + 1 > 100 ? 100 : today - DAY0 + 1;
        require(address(r).balance == cycles * 1 ether, "re-entry paid twice");
    }

    /// SC01.2 / SC01.3: on RecurringPayer, the executor can only runDue; a stranger can do nothing.
    function testFuzz_recurringPayerPowers(address caller, uint8 align, uint16 later) public {
        address exec = address(0xE0E0);
        address owner_ = address(0x0C0C);
        vm.assume(caller != owner_ && caller != exec);
        align = align % 32;
        vm.deal(owner_, 100 ether);
        vm.prank(owner_);
        RecurringPayer rp = new RecurringPayer{value: 50 ether}(
            exec, _m(PAYEE, 1 ether, DAY0 + 10, 7, 4), RecurringPayer.Terms(align, false)
        );
        uint256 id = rp.FIRST_ID();
        vm.prank(caller);
        vm.expectRevert();
        rp.runDue(_ids(id));
        vm.prank(exec);
        vm.expectRevert();
        rp.withdraw(1);
        vm.prank(exec);
        vm.expectRevert();
        rp.setExecutor(exec);
        vm.prank(exec);
        vm.expectRevert();
        rp.addMandates(_m(exec, 1 ether, DAY0, 1, 1), RecurringPayer.Terms(0, false));
        vm.prank(exec);
        vm.expectRevert();
        rp.cancel(id);
        // The executor pays at most the cycles due within alignDays, at most count.
        uint32 today = DAY0 + later % 60;
        vm.warp(uint256(today) * 1 days);
        uint256 before = PAYEE.balance;
        vm.prank(exec);
        rp.runDue(_ids3(id));
        vm.prank(exec);
        rp.runDue(_ids3(id));
        MandateLib.Mandate memory m = _m(PAYEE, 1 ether, DAY0 + 10, 7, 4)[0];
        uint256 n = lib.dueBy(m, today + align);
        require(PAYEE.balance - before == n * 1 ether, "executor paid other than the due cycles");
        require(address(rp).balance == 50 ether - n * 1 ether, "deposit moved elsewhere");
    }

    /// SC01.2: only the owner pays through its BatchPayer, and the value must match the list.
    function testFuzz_batchPayerOwnerOnly(address caller, uint96 a, uint96 b) public {
        address owner_ = address(0x0D0D);
        vm.assume(caller != owner_);
        vm.prank(owner_);
        BatchPayer bp = new BatchPayer();
        address[] memory to = new address[](2);
        (to[0], to[1]) = (address(0x1111), address(0x2222));
        uint256[] memory am = new uint256[](2);
        (am[0], am[1]) = (uint256(a), uint256(b));
        vm.deal(caller, uint256(a) + b);
        vm.prank(caller);
        vm.expectRevert();
        bp.payChunk{value: uint256(a) + b}(bytes32(0), to, am, true);
        vm.deal(owner_, uint256(a) + b + 1);
        vm.prank(owner_);
        vm.expectRevert();
        bp.payChunk{value: uint256(a) + b + 1}(bytes32(0), to, am, true);
    }

    /// 7702.1: the stateless BatchExecutor spends only on a self-call.
    function testFuzz_batchExecutorSelfOnly(address caller) public {
        address acct = address(0xACC7);
        vm.assume(caller != acct);
        BatchExecutor be = new BatchExecutor();
        vm.etch(acct, abi.encodePacked(hex"ef0100", address(be)));
        vm.deal(acct, 10 ether);
        address[] memory to = new address[](1);
        to[0] = caller;
        uint256[] memory am = new uint256[](1);
        am[0] = 0;
        vm.prank(caller);
        vm.expectRevert();
        BatchExecutor(payable(acct)).payChunk(bytes32(0), to, am, true);
        require(acct.balance == 10 ether);
    }

    function _ids(uint256 id) internal pure returns (uint256[] memory a) {
        a = new uint256[](1);
        a[0] = id;
    }

    function _ids3(uint256 id) internal pure returns (uint256[] memory a) {
        a = new uint256[](3);
        (a[0], a[1], a[2]) = (id, id, id);
    }
}
