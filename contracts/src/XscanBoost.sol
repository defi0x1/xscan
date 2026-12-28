// SPDX-License-Identifier: MIT
pragma solidity 0.8.24;

/// Passes each payment on to the project wallet and records which token it boosts. Holds no money, has no owner,
/// cannot be changed. The prices and the rules for what a payment is worth are in the Xscan server.
contract XscanBoost {
    address payable public immutable treasury;

    event Boosted(address indexed token, address indexed payer, uint256 amount);

    error ZeroAddress();
    error ZeroAmount();
    error TransferFailed();

    constructor(address payable treasury_) {
        if (treasury_ == address(0)) revert ZeroAddress();
        treasury = treasury_;
    }

    function boost(address token) external payable {
        if (token == address(0)) revert ZeroAddress();
        if (msg.value == 0) revert ZeroAmount();
        emit Boosted(token, msg.sender, msg.value);
        // call, not transfer: a Safe needs more than 2300 gas to receive.
        (bool ok,) = treasury.call{value: msg.value}("");
        if (!ok) revert TransferFailed();
    }
}
