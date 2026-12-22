# Demo

The demo shows one claim: **control of the account follows the NFT.** Every step links to its transaction on [stellar.expert](https://stellar.expert/explorer/testnet).

## Scripted flows (done)

Three scripts run the whole lifecycle on testnet and record every transaction in [EVIDENCE.md](../EVIDENCE.md).

**Core flow:** `cd scripts && npm run flows`

1. Ali mints a test NFT.
2. The registry gives the account address before the account exists.
3. Ali funds that address.
4. Bob, who does not own the NFT, deploys the account.
5. Ali pays from the account (Path A).
6. Bob tries the same and fails on chain.
7. The NFT moves to Ayşe.
8. Ali is now rejected on chain, and Ayşe pays from the same account.
9. Ayşe authorizes a direct XLM transfer from the account through CAP-71 (Path B). Her G key is the delegate, and Bob only submits.
10. The self-transfer guard and the lock reject what they should.

**stellar-8004 flow:** `cd scripts && npm run flow:8004`

It uses the stellar-8004 testnet identity registry `CDE3K4COIAGWNNJQQLL26SYI3KBJF5FUDHXG5FA6GYDJCG7T5V7FIWZH` and does not change it.

1. Ali registers a test agent and receives agent NFT `#n`.
2. Ali creates the Heybe account for `(identity_registry, n)` and funds it.
3. Ali calls `execute(identity_registry, "set_agent_wallet", [Ali, n, account])`. The account authorizes as `new_wallet`, because it is the direct invoker.
4. `get_agent_wallet(n)` returns the Heybe account.
5. Ali transfers the agent NFT to Ayşe. The registry clears `agentWallet`, as designed.
6. The account now answers to Ayşe. She spends from it and re-binds it as the agent wallet in one call.
7. Ali's attempt to spend fails on chain.

**Sale flow:** `cd scripts && npm run flow:sale`

It sells an agent together with its money through the [reference market](interface.md#market-reference).

1. Ali registers an agent, creates its account and puts 10 XLM in it.
2. Ali lists the agent for 25 XLM. The NFT stays with him, and the account keeps paying.
3. Ayşe looks at the account and signs a purchase for exactly what she saw.
4. Before it lands, Ali takes the 9 XLM out. Her purchase fails on chain, and she keeps her money.
5. Ali tries to leave an allowance behind to use after the sale. The account refuses.
6. Ali puts the money back. Ayşe looks again and buys: payment and agent change hands in one transaction.
7. Ali is rejected. Ayşe spends from the account and binds it as the agent's wallet.

## Web app (live)

[heybeonstellar.vercel.app/testnet](https://heybeonstellar.vercel.app/testnet) runs the core flow in the browser with your own wallet, connected through Stellar Wallets Kit. The buyer, Bob, is a test key kept in the browser, so one wallet is enough. The app is not part of this repository.

| Step | What you do | What you see |
|---|---|---|
| 1 | Connect your wallet | Your testnet address and XLM balance |
| 2 | Mint a test NFT, or open an existing one such as a stellar-8004 agent | The NFT and its wallet address |
| 3 | Put XLM in the wallet | The balance, before the wallet exists |
| 4 | Create the wallet | Created at the address it already had |
| 5 | Pay from the wallet | You own the NFT, so your signature works |
| 6 | Hand the NFT to Bob | An ordinary NFT transfer; nothing in the wallet moves |
| 7 | Try to pay again | Rejected on chain |
| 8 | Pay as Bob | Same wallet, new owner |

Next: buying and selling through the market in the same app.
