// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

/// @notice A mandate's schedule maths, shared by every contract that pays mandates. It must
/// match the engine's `batch/mandate.rs` `Mandate::due` exactly: days are whole UTC days since
/// 1970-01-01, and a monthly mandate keeps the start's day of the month, clamped to the
/// month's last day (31 Jan -> 28 Feb -> 31 Mar).
library MandateLib {
    /// Zero means monthly; a set high bit encodes a multi-month interval.
    uint32 internal constant MONTHLY = 0;
    uint32 internal constant MONTHS_FLAG = 1 << 31;

    struct Mandate {
        address payee;
        uint128 amount;
        uint128 cap;
        uint32 start;
        uint32 every;
        uint32 count;
        uint32 paid;
        bool paused;
        bool cancelled;
    }

    /// Due day of cycle `n` (0-based).
    function due(Mandate memory m, uint32 n) internal pure returns (uint32) {
        if (m.every != MONTHLY && m.every & MONTHS_FLAG == 0) return m.start + n * m.every;
        (uint256 y, uint256 mo, uint256 d) = civil(m.start);
        uint256 step = m.every == MONTHLY ? 1 : m.every & ~MONTHS_FLAG;
        uint256 months = mo - 1 + uint256(n) * step;
        y += months / 12;
        mo = months % 12 + 1;
        uint256 len = monthLen(y, mo);
        return uint32(dayNumber(y, mo, d < len ? d : len));
    }

    /// How many of the mandate's cycles fall due on or before `day`, at most `count`.
    function dueBy(Mandate memory m, uint32 day) internal pure returns (uint32) {
        if (day < m.start) return 0;
        uint256 n;
        if (m.every != MONTHLY && m.every & MONTHS_FLAG == 0) {
            n = uint256(day - m.start) / m.every + 1;
        } else {
            (uint256 sy, uint256 sm,) = civil(m.start);
            (uint256 y, uint256 mo,) = civil(day);
            // The cycle in the latest eligible month counts only if due by `day`.
            uint256 diff = (y * 12 + mo) - (sy * 12 + sm);
            uint256 step = m.every == MONTHLY ? 1 : m.every & ~MONTHS_FLAG;
            uint256 cycle = diff / step;
            n = cycle >= m.count ? m.count : (due(m, uint32(cycle)) <= day ? cycle + 1 : cycle);
        }
        return n > m.count ? m.count : uint32(n);
    }

    function leap(uint256 y) internal pure returns (bool) {
        return (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    }

    function monthLen(uint256 y, uint256 m) internal pure returns (uint256) {
        if (m == 2) return leap(y) ? 29 : 28;
        if (m == 4 || m == 6 || m == 9 || m == 11) return 30;
        return 31;
    }

    /// Days since 1970-01-01 for a date in 1970 or later (H. Hinnant's algorithm).
    function dayNumber(uint256 y, uint256 m, uint256 d) internal pure returns (uint256) {
        if (m <= 2) y -= 1;
        uint256 era = y / 400;
        uint256 yoe = y - era * 400;
        uint256 doy = (153 * (m > 2 ? m - 3 : m + 9) + 2) / 5 + d - 1;
        uint256 doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        return era * 146_097 + doe - 719_468;
    }

    function civil(uint256 z) internal pure returns (uint256 y, uint256 m, uint256 d) {
        z += 719_468;
        uint256 era = z / 146_097;
        uint256 doe = z - era * 146_097;
        uint256 yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        uint256 doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        uint256 mp = (5 * doy + 2) / 153;
        d = doy - (153 * mp + 2) / 5 + 1;
        m = mp < 10 ? mp + 3 : mp - 9;
        y = yoe + era * 400 + (m <= 2 ? 1 : 0);
    }
}
