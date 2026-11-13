// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

/// @notice ERC-20 `transfer` and `transferFrom` that tell success from failure for every token
/// the engine pins: one that returns `true`, one that returns nothing (USDT-style), and one that
/// reverts or returns `false`. A call to an address without code counts as a failure, so a
/// wrong token address can never look like a paid batch.
library TokenCall {
    function transfer(address token, address to, uint256 amount) internal returns (bool) {
        return _call(token, abi.encodeWithSelector(0xa9059cbb, to, amount));
    }

    function transferFrom(address token, address from, address to, uint256 amount) internal returns (bool) {
        return _call(token, abi.encodeWithSelector(0x23b872dd, from, to, amount));
    }

    function _call(address token, bytes memory data) private returns (bool) {
        if (token.code.length == 0) return false;
        (bool ok, bytes memory ret) = token.call(data);
        return ok && (ret.length == 0 || (ret.length == 32 && abi.decode(ret, (bool))));
    }
}
