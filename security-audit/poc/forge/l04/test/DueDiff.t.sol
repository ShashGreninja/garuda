// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {MandateLib} from "audited/MandateLib.sol";
import {Cases} from "./Cases.sol";

/// Every case: [start, every, count, n, engineDue]. MandateLib.due must equal the engine's day,
/// and dueBy(engineDue) must count cycle n (and dueBy(engineDue - 1) must not).
contract DueDiff {
    function test_contractMatchesEngine() public pure {
        uint256[5][] memory c = Cases.all();
        for (uint256 i; i < c.length; ++i) {
            MandateLib.Mandate memory m = MandateLib.Mandate({
                payee: address(1), amount: 1, cap: 1, start: uint32(c[i][0]), every: uint32(c[i][1]),
                count: uint32(c[i][2]), paid: 0, paused: false, cancelled: false
            });
            uint32 n = uint32(c[i][3]);
            uint32 d = MandateLib.due(m, n);
            require(d == c[i][4], string.concat("due differs at case ", _s(i)));
            require(MandateLib.dueBy(m, d) >= n + 1, string.concat("dueBy low at case ", _s(i)));
            if (d > m.start) {
                require(MandateLib.dueBy(m, d - 1) <= n, string.concat("dueBy high at case ", _s(i)));
            }
        }
    }

    function _s(uint256 v) private pure returns (string memory) {
        if (v == 0) return "0";
        bytes memory b;
        while (v != 0) { b = abi.encodePacked(bytes1(uint8(48 + v % 10)), b); v /= 10; }
        return string(b);
    }
}
