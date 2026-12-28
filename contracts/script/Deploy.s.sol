// SPDX-License-Identifier: MIT
pragma solidity 0.8.24;

import {XscanBoost} from "../src/XscanBoost.sol";

interface Vm {
    function envAddress(string calldata name) external view returns (address);
    function startBroadcast() external;
    function stopBroadcast() external;
}

contract Deploy {
    Vm constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));

    /// Reverts when TREASURY is not set, before anything is sent.
    function run() external returns (XscanBoost boost) {
        address treasury = vm.envAddress("TREASURY");
        vm.startBroadcast();
        boost = new XscanBoost(payable(treasury));
        vm.stopBroadcast();
    }
}
