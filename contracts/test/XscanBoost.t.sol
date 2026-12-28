// SPDX-License-Identifier: MIT
pragma solidity 0.8.24;

import {XscanBoost} from "../src/XscanBoost.sol";
import {Deploy} from "../script/Deploy.s.sol";

/// The few cheat codes needed, so that the project has no dependencies.
interface Vm {
    struct Log {
        bytes32[] topics;
        bytes data;
        address emitter;
    }

    function deal(address who, uint256 balance) external;
    function prank(address sender) external;
    function assume(bool condition) external pure;
    function setEnv(string calldata name, string calldata value) external;
    function toString(address value) external pure returns (string memory);
    function expectRevert() external;
    function expectRevert(bytes4 error) external;
    function recordLogs() external;
    function getRecordedLogs() external returns (Log[] memory);
}

/// Like a Safe: receiving writes storage, which takes more than 2300 gas.
contract WalletTreasury {
    uint256 public received;

    receive() external payable {
        received += msg.value;
    }
}

contract RevertingTreasury {
    receive() external payable {
        revert("no");
    }
}

/// Calls boost again with half of what it gets, once.
contract ReentrantTreasury {
    address constant OTHER = address(0xBEEF);
    bool entered;

    receive() external payable {
        if (entered) return;
        entered = true;
        XscanBoost(msg.sender).boost{value: msg.value / 2}(OTHER);
    }
}

contract XscanBoostTest {
    Vm constant vm = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));
    address constant TOKEN = address(0x70CE);
    address constant PAYER = address(0xCAFE);
    address payable constant TREASURY = payable(address(0x7EA5));

    XscanBoost boost = new XscanBoost(TREASURY);

    function pay(XscanBoost to, address token, uint256 amount) internal {
        vm.deal(PAYER, amount);
        vm.prank(PAYER);
        to.boost{value: amount}(token);
    }

    function checkLog(Vm.Log memory log, XscanBoost from, address token, address payer, uint256 amount) internal pure {
        require(log.emitter == address(from), "emitter");
        require(log.topics.length == 3, "topics");
        require(log.topics[0] == keccak256("Boosted(address,address,uint256)"), "signature");
        require(log.topics[1] == bytes32(uint256(uint160(token))), "token");
        require(log.topics[2] == bytes32(uint256(uint160(payer))), "payer");
        require(keccak256(log.data) == keccak256(abi.encode(amount)), "amount");
    }

    function test_treasuryIsSet() public view {
        require(boost.treasury() == TREASURY);
    }

    function test_rejectsZeroTreasury() public {
        vm.expectRevert(XscanBoost.ZeroAddress.selector);
        new XscanBoost(payable(address(0)));
    }

    function testFuzz_forwardsEverythingInTheSameCall(address token, uint256 amount) public {
        vm.assume(token != address(0) && amount != 0);
        vm.recordLogs();
        pay(boost, token, amount);
        require(TREASURY.balance == amount, "treasury");
        require(address(boost).balance == 0, "contract");
        require(PAYER.balance == 0, "payer");
        Vm.Log[] memory logs = vm.getRecordedLogs();
        require(logs.length == 1, "one event");
        checkLog(logs[0], boost, token, PAYER, amount);
    }

    function test_treasuryThatIsAContract() public {
        WalletTreasury wallet = new WalletTreasury();
        vm.deal(address(this), 1 ether);
        (bool ok,) = address(wallet).call{value: 1, gas: 0}(""); // only the 2300 gas stipend
        require(!ok, "the wallet must need more than 2300 gas");

        XscanBoost b = new XscanBoost(payable(address(wallet)));
        pay(b, TOKEN, 1 ether);
        require(wallet.received() == 1 ether && address(wallet).balance == 1 ether, "treasury");
        require(address(b).balance == 0, "contract");
    }

    function test_revertingTreasuryLeavesTheMoneyWithThePayer() public {
        XscanBoost b = new XscanBoost(payable(address(new RevertingTreasury())));
        vm.deal(PAYER, 1 ether);
        vm.prank(PAYER);
        vm.expectRevert(XscanBoost.TransferFailed.selector);
        b.boost{value: 1 ether}(TOKEN);
        require(PAYER.balance == 1 ether && address(b).balance == 0);
    }

    function test_reentrancyMovesOnlyTheTreasurysOwnMoney() public {
        ReentrantTreasury treasury = new ReentrantTreasury();
        XscanBoost b = new XscanBoost(payable(address(treasury)));
        vm.recordLogs();
        pay(b, TOKEN, 1 ether);
        require(address(treasury).balance == 1 ether && address(b).balance == 0, "balances");
        Vm.Log[] memory logs = vm.getRecordedLogs();
        require(logs.length == 2, "two events");
        checkLog(logs[0], b, TOKEN, PAYER, 1 ether);
        checkLog(logs[1], b, address(0xBEEF), address(treasury), 0.5 ether);
    }

    function test_rejectsZeroValue() public {
        vm.expectRevert(XscanBoost.ZeroAmount.selector);
        boost.boost(TOKEN);
    }

    function test_rejectsZeroToken() public {
        vm.deal(address(this), 1 ether);
        vm.expectRevert(XscanBoost.ZeroAddress.selector);
        boost.boost{value: 1 ether}(address(0));
    }

    /// No receive and no fallback: money sent by mistake bounces.
    function test_refusesPlainTransfersAndUnknownCalls() public {
        vm.deal(address(this), 1 ether);
        (bool ok,) = address(boost).call{value: 1 ether}("");
        require(!ok, "plain transfer");
        (ok,) = address(boost).call{value: 1 ether}(abi.encodeWithSignature("withdraw()"));
        require(!ok, "unknown call");
        require(address(boost).balance == 0);
    }

    /// The environment is shared by tests that run in parallel: keep everything that sets it in here.
    function test_deployScriptNeedsATreasury() public {
        Deploy deploy = new Deploy();
        vm.setEnv("TREASURY", "");
        vm.expectRevert();
        deploy.run();
        vm.setEnv("TREASURY", vm.toString(TREASURY));
        require(deploy.run().treasury() == TREASURY);
    }
}
