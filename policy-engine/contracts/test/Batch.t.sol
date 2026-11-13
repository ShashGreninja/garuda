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
    function startPrank(address sender) external;
    function stopPrank() external;
    function warp(uint256 timestamp) external;
    function expectRevert(bytes calldata revertData) external;
    function expectRevert(bytes4 selector) external;
    function expectRevert() external;
    function addr(uint256 privateKey) external returns (address);
    function assume(bool condition) external;
    function signAndAttachDelegation(address implementation, uint256 privateKey)
        external
        returns (SignedDelegation memory);

    struct Log {
        bytes32[] topics;
        bytes data;
        address emitter;
    }

    function recordLogs() external;
    function getRecordedLogs() external returns (Log[] memory);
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

/// An ERC-20 for the token tests: returns a bool, refuses `blocked` as a recipient (like a
/// blocklisted USDC holder), and, with `quiet`, returns nothing at all (like USDT).
contract TestToken {
    string public constant symbol = "TST";
    uint8 public constant decimals = 6;
    mapping(address => uint256) public balanceOf;
    mapping(address => mapping(address => uint256)) public allowance;
    address public blocked;
    bool public quiet;

    constructor(bool quiet_) {
        quiet = quiet_;
    }

    function mint(address to, uint256 amount) external {
        balanceOf[to] += amount;
    }

    function block_(address who) external {
        blocked = who;
    }

    function approve(address spender, uint256 amount) external returns (bool) {
        allowance[msg.sender][spender] = amount;
        return true;
    }

    function transfer(address to, uint256 amount) external {
        _move(msg.sender, to, amount);
    }

    function transferFrom(address from, address to, uint256 amount) external {
        require(allowance[from][msg.sender] >= amount, "allowance");
        allowance[from][msg.sender] -= amount;
        _move(from, to, amount);
    }

    function _move(address from, address to, uint256 amount) private {
        require(to != blocked, "blocked");
        require(balanceOf[from] >= amount, "balance");
        balanceOf[from] -= amount;
        balanceOf[to] += amount;
        if (!quiet) {
            assembly {
                mstore(0, 1)
                return(0, 32)
            }
        }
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

    // --- payChunk (f020203: one-off pay runs, modes B, B.1, B.2) ---

    bytes32 constant CHUNK = keccak256("R-test-C1");
    bytes32 constant CHUNK_PAID = keccak256("ChunkPaid(bytes32,uint256,uint256,uint256)");
    bytes32 constant PAYMENT_FAILED = keccak256("PaymentFailed(bytes32,uint256,address,uint256)");

    function three(address x, address y, address z)
        internal
        pure
        returns (address[] memory to, uint256[] memory amounts)
    {
        to = new address[](3);
        amounts = new uint256[](3);
        (to[0], to[1], to[2]) = (x, y, z);
        (amounts[0], amounts[1], amounts[2]) = (1, 2, 3);
    }

    /// The chunk's own logs, checked: emitter, chunk topic, and the ChunkPaid numbers.
    function chunkLogs(address emitter, uint256 paid, uint256 failed, uint256 refunded)
        internal
        returns (uint256 failures)
    {
        Vm.Log[] memory logs = vm.getRecordedLogs();
        bool summary;
        for (uint256 i; i < logs.length; ++i) {
            if (logs[i].emitter != emitter) continue;
            require(logs[i].topics[1] == CHUNK, "wrong chunk id");
            if (logs[i].topics[0] == PAYMENT_FAILED) ++failures;
            if (logs[i].topics[0] == CHUNK_PAID) {
                (uint256 p, uint256 f, uint256 r) = abi.decode(logs[i].data, (uint256, uint256, uint256));
                eq(p, paid);
                eq(f, failed);
                eq(r, refunded);
                summary = true;
            }
        }
        require(summary, "no ChunkPaid log");
    }

    function test_chunk_atomic_pays_all_and_logs_the_chunk() public {
        BatchPayer p = new BatchPayer();
        (address[] memory to, uint256[] memory amt) = three(A, B, address(0xC0C0));
        vm.deal(address(this), 6);
        vm.recordLogs();
        p.payChunk{value: 6}(CHUNK, to, amt, true);
        eq(A.balance, 1);
        eq(B.balance, 2);
        eq(address(0xC0C0).balance, 3);
        eq(chunkLogs(address(p), 3, 0, 0), 0);
    }

    function test_chunk_atomic_reverts_on_any_failure() public {
        BatchPayer p = new BatchPayer();
        Rejects r = new Rejects();
        (address[] memory to, uint256[] memory amt) = three(A, address(r), B);
        vm.deal(address(this), 6);
        vm.expectRevert(abi.encodeWithSelector(BatchPayer.TransferFailed.selector, 1, address(r)));
        p.payChunk{value: 6}(CHUNK, to, amt, true);
        eq(A.balance, 0);
    }

    function test_chunk_per_payment_skips_failures_and_refunds_them() public {
        BatchPayer p = new BatchPayer();
        Rejects r = new Rejects();
        Hungry h = new Hungry();
        (address[] memory to, uint256[] memory amt) = three(A, address(r), address(h));
        vm.deal(address(this), 6);
        vm.recordLogs();
        p.payChunk{value: 6}(CHUNK, to, amt, false);
        eq(A.balance, 1);
        eq(address(r).balance, 0);
        eq(address(h).balance, 0);
        eq(address(this).balance, 5); // 2 + 3 refunded
        eq(address(p).balance, 0);
        eq(chunkLogs(address(p), 1, 2, 5), 2);
    }

    function test_chunk_checks_value_before_paying_anyone() public {
        BatchPayer p = new BatchPayer();
        (address[] memory to, uint256[] memory amt) = three(A, B, address(0xC0C0));
        vm.deal(address(this), 10);
        // Short by 1: without the up-front check, non-atomic mode would pay A and B and
        // report the third as failed.
        vm.expectRevert(abi.encodeWithSelector(BatchPayer.ValueMismatch.selector, 5, 6));
        p.payChunk{value: 5}(CHUNK, to, amt, false);
        vm.expectRevert(abi.encodeWithSelector(BatchPayer.ValueMismatch.selector, 7, 6));
        p.payChunk{value: 7}(CHUNK, to, amt, true);
        eq(A.balance, 0);
    }

    function test_chunk_rejects_strangers() public {
        BatchPayer p = new BatchPayer();
        (address[] memory to, uint256[] memory amt) = three(A, B, address(0xC0C0));
        vm.deal(address(0xBAD), 6);
        vm.prank(address(0xBAD));
        vm.expectRevert(BatchPayer.NotOwner.selector);
        p.payChunk{value: 6}(CHUNK, to, amt, false);
    }

    function test_executor_chunk_keeps_failed_eth_in_the_account() public {
        BatchExecutor impl = new BatchExecutor();
        uint256 key = 0xA11CE5EC;
        address eoa = vm.addr(key);
        vm.deal(eoa, 10);
        vm.signAndAttachDelegation(address(impl), key);
        Rejects r = new Rejects();
        (address[] memory to, uint256[] memory amt) = three(A, address(r), B);
        vm.recordLogs();
        vm.prank(eoa);
        BatchExecutor(payable(eoa)).payChunk{value: 6}(CHUNK, to, amt, false);
        eq(A.balance, 1);
        eq(B.balance, 3);
        eq(eoa.balance, 6); // 10 - 1 - 3
        eq(chunkLogs(eoa, 2, 1, 2), 1);
    }

    function test_executor_chunk_is_atomic_and_self_only() public {
        BatchExecutor impl = new BatchExecutor();
        uint256 key = 0xA11CE5EC;
        address eoa = vm.addr(key);
        vm.deal(eoa, 10);
        vm.signAndAttachDelegation(address(impl), key);
        Rejects r = new Rejects();
        (address[] memory to, uint256[] memory amt) = three(A, address(r), B);
        vm.prank(eoa);
        vm.expectRevert(abi.encodeWithSelector(BatchExecutor.TransferFailed.selector, 1, address(r)));
        BatchExecutor(payable(eoa)).payChunk{value: 6}(CHUNK, to, amt, true);
        vm.expectRevert(BatchExecutor.NotSelf.selector);
        BatchExecutor(payable(eoa)).payChunk(CHUNK, to, amt, false);
        eq(eoa.balance, 10);
    }

    function testFuzz_chunk_moves_exactly_the_value(uint8 n, uint64 seed, bool atomic) public {
        n = uint8(bound(n, 1, 40));
        BatchPayer p = new BatchPayer();
        Rejects r = new Rejects();
        address[] memory to = new address[](n);
        uint256[] memory amt = new uint256[](n);
        uint256 total;
        uint256 toRejects;
        for (uint256 i; i < n; ++i) {
            bool bad = !atomic && uint256(keccak256(abi.encode(seed, i))) % 4 == 0;
            to[i] = bad ? address(r) : address(uint160(0x1000 + i));
            amt[i] = 1 + (uint256(keccak256(abi.encode(seed, i, "a"))) % 1e18);
            total += amt[i];
            if (bad) toRejects += amt[i];
        }
        vm.deal(address(this), total);
        p.payChunk{value: total}(CHUNK, to, amt, atomic);
        eq(address(p).balance, 0);
        eq(address(this).balance, toRejects);
        for (uint256 i; i < n; ++i) {
            if (to[i] != address(r)) eq(to[i].balance, amt[i]);
        }
    }


    // --- ERC-20 chunks (D96) ---

    function test_token_chunk_pulls_exactly_and_leaves_no_allowance() public {
        for (uint256 q; q < 2; ++q) {
            TestToken t = new TestToken(q == 1);
            BatchPayer p = new BatchPayer();
            (address[] memory to, uint256[] memory amt) = three(A, B, address(0xC0C0));
            t.mint(address(this), 10);
            t.approve(address(p), 6);
            p.payTokenChunk(CHUNK, address(t), to, amt, true);
            eq(t.balanceOf(A), 1);
            eq(t.balanceOf(B), 2);
            eq(t.balanceOf(address(0xC0C0)), 3);
            eq(t.balanceOf(address(this)), 4);
            eq(t.balanceOf(address(p)), 0);
            eq(t.allowance(address(this), address(p)), 0);
        }
    }

    function test_token_chunk_atomic_reverts_and_per_payment_refunds() public {
        TestToken t = new TestToken(false);
        BatchPayer p = new BatchPayer();
        t.block_(B);
        (address[] memory to, uint256[] memory amt) = three(A, B, address(0xC0C0));
        t.mint(address(this), 6);
        t.approve(address(p), 6);
        vm.expectRevert(abi.encodeWithSelector(BatchPayer.TransferFailed.selector, 1, B));
        p.payTokenChunk(CHUNK, address(t), to, amt, true);
        eq(t.balanceOf(address(this)), 6); // the pull was rolled back too
        p.payTokenChunk(CHUNK, address(t), to, amt, false);
        eq(t.balanceOf(A), 1);
        eq(t.balanceOf(B), 0);
        eq(t.balanceOf(address(0xC0C0)), 3);
        eq(t.balanceOf(address(this)), 2); // B's 2 came back
        eq(t.balanceOf(address(p)), 0);
    }

    function test_token_chunk_refuses_strangers_short_allowance_and_non_tokens() public {
        TestToken t = new TestToken(false);
        BatchPayer p = new BatchPayer();
        (address[] memory to, uint256[] memory amt) = three(A, B, address(0xC0C0));
        t.mint(address(this), 6);
        t.approve(address(p), 5);
        vm.expectRevert(abi.encodeWithSelector(BatchPayer.PullFailed.selector, address(t), 6));
        p.payTokenChunk(CHUNK, address(t), to, amt, false);
        vm.expectRevert(abi.encodeWithSelector(BatchPayer.PullFailed.selector, address(0xDEAD), 6));
        p.payTokenChunk(CHUNK, address(0xDEAD), to, amt, false); // no code: never "paid"
        vm.prank(address(0xBAD));
        vm.expectRevert(BatchPayer.NotOwner.selector);
        p.payTokenChunk(CHUNK, address(t), to, amt, false);
    }

    function test_executor_token_chunk_pays_from_the_account_only() public {
        BatchExecutor impl = new BatchExecutor();
        uint256 key = 0xA11CE5EC;
        address eoa = vm.addr(key);
        vm.signAndAttachDelegation(address(impl), key);
        TestToken t = new TestToken(true);
        t.block_(B);
        t.mint(eoa, 10);
        (address[] memory to, uint256[] memory amt) = three(A, B, address(0xC0C0));
        vm.prank(eoa);
        vm.expectRevert(abi.encodeWithSelector(BatchExecutor.TransferFailed.selector, 1, B));
        BatchExecutor(payable(eoa)).payTokenChunk(CHUNK, address(t), to, amt, true);
        vm.prank(eoa);
        BatchExecutor(payable(eoa)).payTokenChunk(CHUNK, address(t), to, amt, false);
        eq(t.balanceOf(A), 1);
        eq(t.balanceOf(address(0xC0C0)), 3);
        eq(t.balanceOf(eoa), 6); // B's 2 never left
        vm.expectRevert(BatchExecutor.NotSelf.selector);
        BatchExecutor(payable(eoa)).payTokenChunk(CHUNK, address(t), to, amt, false);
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
