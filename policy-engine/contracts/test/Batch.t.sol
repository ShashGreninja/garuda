// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {BatchPayer} from "../src/BatchPayer.sol";
import {BatchExecutor} from "../src/BatchExecutor.sol";
import {RecurringPayment} from "../src/RecurringPayment.sol";

/// Only the cheatcodes these tests use, so the project needs no forge-std submodule.
interface Vm {
    struct SignedDelegation {
        uint8 v;
        bytes32 r;
        bytes32 s;
        uint64 nonce;
        address implementation;
    }

    function deal(address who, uint256 wei_) external;
    function prank(address sender) external;
    function warp(uint256 timestamp) external;
    function expectRevert(bytes calldata revertData) external;
    function expectRevert(bytes4 selector) external;
    function expectRevert() external;
    function addr(uint256 privateKey) external returns (address);
    function assume(bool condition) external;
    function signAndAttachDelegation(address implementation, uint256 privateKey)
        external
        returns (SignedDelegation memory);
}

/// Accepts ETH but burns more than the 2300-gas stipend doing it.
contract Hungry {
    uint256 public n;

    receive() external payable {
        n += 1;
    }
}

contract Rejects {
    receive() external payable {
        revert("no");
    }
}

contract BatchTest {
    Vm constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));

    address constant A = address(0xA11CE);
    address constant B = address(0xB0B);

    function eq(uint256 a, uint256 b) internal pure {
        require(a == b, "not equal");
    }

    function lists(address x, address y, uint256 ax, uint256 by)
        internal
        pure
        returns (address[] memory to, uint256[] memory amounts)
    {
        to = new address[](2);
        amounts = new uint256[](2);
        (to[0], to[1], amounts[0], amounts[1]) = (x, y, ax, by);
    }

    // --- BatchPayer ---

    function test_payer_pays_everyone_exactly() public {
        BatchPayer p = new BatchPayer();
        (address[] memory to, uint256[] memory amt) = lists(A, B, 1 ether, 2 ether);
        vm.deal(address(this), 3 ether);
        p.pay{value: 3 ether}(to, amt);
        eq(A.balance, 1 ether);
        eq(B.balance, 2 ether);
        eq(address(p).balance, 0);
    }

    function test_payer_rejects_strangers() public {
        BatchPayer p = new BatchPayer();
        (address[] memory to, uint256[] memory amt) = lists(A, B, 1, 2);
        vm.deal(address(0xBAD), 3);
        vm.prank(address(0xBAD));
        vm.expectRevert(BatchPayer.NotOwner.selector);
        p.pay{value: 3}(to, amt);
    }

    function test_payer_rejects_wrong_value_both_ways() public {
        BatchPayer p = new BatchPayer();
        (address[] memory to, uint256[] memory amt) = lists(A, B, 1, 2);
        vm.deal(address(this), 10);
        vm.expectRevert(abi.encodeWithSelector(BatchPayer.ValueMismatch.selector, 4, 3));
        p.pay{value: 4}(to, amt); // overpaying would strand ETH in the contract
        vm.expectRevert(); // underpaying runs out of balance mid-loop
        p.pay{value: 2}(to, amt);
    }

    function test_payer_rejects_length_mismatch() public {
        BatchPayer p = new BatchPayer();
        address[] memory to = new address[](2);
        uint256[] memory amt = new uint256[](1);
        vm.expectRevert(BatchPayer.LengthMismatch.selector);
        p.pay(to, amt);
    }

    function test_payer_is_all_or_nothing() public {
        BatchPayer p = new BatchPayer();
        Rejects r = new Rejects();
        (address[] memory to, uint256[] memory amt) = lists(A, address(r), 1, 2);
        vm.deal(address(this), 3);
        vm.expectRevert(abi.encodeWithSelector(BatchPayer.TransferFailed.selector, 1, address(r)));
        p.pay{value: 3}(to, amt);
        eq(A.balance, 0); // the first transfer was rolled back too
    }

    function test_payer_payee_gets_only_the_stipend() public {
        BatchPayer p = new BatchPayer();
        Hungry h = new Hungry(); // a storage write costs more than 2300 gas
        (address[] memory to, uint256[] memory amt) = lists(A, address(h), 1, 2);
        vm.deal(address(this), 3);
        vm.expectRevert(abi.encodeWithSelector(BatchPayer.TransferFailed.selector, 1, address(h)));
        p.pay{value: 3}(to, amt);
    }

    // --- BatchExecutor under EIP-7702 ---

    function test_executor_pays_from_the_delegated_account() public {
        BatchExecutor impl = new BatchExecutor();
        uint256 key = 0xA11CE5EC;
        address eoa = vm.addr(key);
        vm.deal(eoa, 5 ether);
        vm.signAndAttachDelegation(address(impl), key);
        (address[] memory to, uint256[] memory amt) = lists(A, B, 1 ether, 2 ether);
        vm.prank(eoa);
        BatchExecutor(payable(eoa)).pay{value: 3 ether}(to, amt);
        eq(A.balance, 1 ether);
        eq(B.balance, 2 ether);
        eq(eoa.balance, 2 ether);
    }

    function test_executor_refuses_anyone_but_the_account() public {
        BatchExecutor impl = new BatchExecutor();
        uint256 key = 0xA11CE5EC;
        address eoa = vm.addr(key);
        vm.deal(eoa, 5 ether);
        vm.signAndAttachDelegation(address(impl), key);
        (address[] memory to, uint256[] memory amt) = lists(A, B, 1, 2);
        vm.expectRevert(BatchExecutor.NotSelf.selector);
        BatchExecutor(payable(eoa)).pay(to, amt); // msg.sender is this test, not the account
        eq(eoa.balance, 5 ether);
    }

    function test_executor_direct_call_cannot_spend() public {
        BatchExecutor impl = new BatchExecutor();
        (address[] memory to, uint256[] memory amt) = lists(A, B, 1, 2);
        vm.expectRevert(BatchExecutor.NotSelf.selector);
        impl.pay(to, amt);
    }

    function test_delegated_account_still_receives_eth() public {
        BatchExecutor impl = new BatchExecutor();
        uint256 key = 0xA11CE5EC;
        address eoa = vm.addr(key);
        vm.signAndAttachDelegation(address(impl), key);
        vm.deal(address(this), 1 ether);
        (bool ok,) = eoa.call{value: 1 ether}("");
        require(ok, "delegated account refused ETH");
        eq(eoa.balance, 1 ether);
    }

    function test_delegated_account_still_accepts_nfts() public {
        BatchExecutor impl = new BatchExecutor();
        uint256 key = 0xA11CE5EC;
        address eoa = vm.addr(key);
        vm.signAndAttachDelegation(address(impl), key);
        BatchExecutor d = BatchExecutor(payable(eoa));
        require(d.onERC721Received(A, B, 1, "") == BatchExecutor.onERC721Received.selector, "721");
        require(d.onERC1155Received(A, B, 1, 1, "") == BatchExecutor.onERC1155Received.selector, "1155");
        uint256[] memory ids = new uint256[](1);
        require(
            d.onERC1155BatchReceived(A, B, ids, ids, "") == BatchExecutor.onERC1155BatchReceived.selector,
            "1155 batch"
        );
    }

    // --- Fuzz: every batch pays exactly what it lists, or nothing ---

    function testFuzz_payer_pays_exactly_the_list(uint8 n, uint64 seed, uint256 extra) public {
        n = uint8(bound(n, 1, 40));
        BatchPayer p = new BatchPayer();
        address[] memory to = new address[](n);
        uint256[] memory amt = new uint256[](n);
        uint256 total;
        for (uint256 i; i < n; ++i) {
            // Repeats are allowed: the same payee may appear twice (two cycles of one mandate).
            to[i] = address(uint160(0x1000 + uint256(keccak256(abi.encode(seed, i))) % 16));
            amt[i] = uint256(keccak256(abi.encode(seed, i, "a"))) % 1 ether + 1;
            total += amt[i];
        }
        uint256[] memory before = new uint256[](n);
        for (uint256 i; i < n; ++i) before[i] = to[i].balance;
        vm.deal(address(this), total + 1 ether);
        extra = bound(extra, 0, 1 ether);
        if (extra != 0) {
            vm.expectRevert(abi.encodeWithSelector(BatchPayer.ValueMismatch.selector, total + extra, total));
            p.pay{value: total + extra}(to, amt);
            return;
        }
        p.pay{value: total}(to, amt);
        uint256 received;
        for (uint256 i; i < n; ++i) {
            bool firstSeen = true;
            for (uint256 j; j < i; ++j) if (to[j] == to[i]) firstSeen = false;
            if (firstSeen) received += to[i].balance - before[i];
        }
        eq(received, total);
        eq(address(p).balance, 0);
    }

    function testFuzz_executor_never_spends_for_strangers(address caller, uint96 amount) public {
        BatchExecutor impl = new BatchExecutor();
        uint256 key = 0xA11CE5EC;
        address eoa = vm.addr(key);
        vm.assume(caller != eoa);
        vm.deal(eoa, 5 ether);
        vm.signAndAttachDelegation(address(impl), key);
        address[] memory to = new address[](1);
        uint256[] memory amt = new uint256[](1);
        (to[0], amt[0]) = (A, uint256(amount) % 5 ether);
        vm.prank(caller);
        vm.expectRevert(BatchExecutor.NotSelf.selector);
        BatchExecutor(payable(eoa)).pay(to, amt);
        eq(eoa.balance, 5 ether);
    }

    function bound(uint256 x, uint256 lo, uint256 hi) internal pure returns (uint256) {
        return lo + (x % (hi - lo + 1));
    }

    // --- RecurringPayment (baseline) ---

    function test_recurring_enforces_schedule_and_count() public {
        vm.warp(1000);
        RecurringPayment r = new RecurringPayment(A, 1, 1000, 100, 2);
        vm.deal(address(this), 10);
        r.pay{value: 1}();
        vm.expectRevert(abi.encodeWithSelector(RecurringPayment.NotDue.selector, 1100));
        r.pay{value: 1}();
        vm.warp(1100);
        r.pay{value: 1}();
        vm.warp(5000);
        vm.expectRevert(RecurringPayment.Finished.selector);
        r.pay{value: 1}();
        eq(A.balance, 2);
    }

    receive() external payable {}
}
