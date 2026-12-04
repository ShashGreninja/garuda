// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

/// @notice The non-batched baseline: one contract per mandate. The payer calls `pay()` once
/// per cycle with exactly the mandate amount; the contract enforces the schedule.
/// Used to measure what "one recurring contract per mandate" costs; the engine never deploys it.
contract RecurringPayment {
    address public immutable owner;
    address public immutable payee;
    uint256 public immutable amount;
    uint64 public immutable start;
    uint64 public immutable interval;
    uint32 public immutable cycles;
    uint32 public paid;

    error NotOwner();
    error WrongAmount();
    error Finished();
    error NotDue(uint256 dueAt);
    error TransferFailed();

    constructor(address payee_, uint256 amount_, uint64 start_, uint64 interval_, uint32 cycles_) {
        owner = msg.sender;
        payee = payee_;
        amount = amount_;
        start = start_;
        interval = interval_;
        cycles = cycles_;
    }

    function pay() external payable {
        if (msg.sender != owner) revert NotOwner();
        if (msg.value != amount) revert WrongAmount();
        uint32 done = paid;
        if (done >= cycles) revert Finished();
        uint256 dueAt = uint256(start) + uint256(done) * interval;
        if (block.timestamp < dueAt) revert NotDue(dueAt);
        paid = done + 1;
        (bool ok,) = payee.call{value: msg.value}("");
        if (!ok) revert TransferFailed();
    }
}
