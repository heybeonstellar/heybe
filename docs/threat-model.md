# Threat model

Token-bound accounts on EVM have a known set of failure modes. This document lists each one and states how Heybe handles it in the first version. "Residual" is what remains after the mitigation.

## 1. Sale drain

The buyer of an NFT is also buying what its account holds, and the seller controls that account until the sale settles. There are two ways to cheat.

### Before the sale: emptying the account

**Risk.** A seller lists an NFT whose account holds 500 USDC. The buyer agrees to pay for "NFT + 500 USDC". Just before the sale settles, the seller empties the account, and the buyer receives an empty one.

**Mitigation.**
- `state()` increments on every `execute`, every successful `__check_auth` and every `lock`. A marketplace compares it with the value the buyer saw, in the transaction that settles the sale, and refuses if it changed.
- [`contracts/market`](../contracts/market/src/lib.rs) is a reference implementation. The buyer signs the price, the `state` and the balances they saw. `buy` reads all of them again before it pays, and any difference fails the whole transaction. The balances are checked too because they can fall while `state` stands still, for example when an issuer claws an asset back.
- On testnet, a buyer's signed purchase was overtaken by the seller emptying the account, and the network refused the sale: see `sale_refused` in [EVIDENCE.md](../EVIDENCE.md#sale-flow-an-agent-sold-together-with-its-money).
- `lock(until_ledger)` lets a seller hold the account still, so that `state` doesn't move under a buyer. A lock can be extended but not shortened. It stays in force after the sale, so the buyer can't use the account either until it ends.

### After the sale: a leftover allowance

**Risk.** Token allowances are spent with `transfer_from`, which needs the spender's signature and nothing from the account. A seller could `approve` themself for the account's balance, sell the NFT, and collect the money afterwards. A lock doesn't stop it, and `state` doesn't move when it happens. The same goes for NFTs held in the account, through `approve` and `approve_for_all`. ERC-6551 accounts share this problem.

**Mitigation.** The account never grants an allowance. `execute` and `__check_auth` refuse `approve` (SEP-41 and SEP-50) and `approve_for_all` (SEP-50) with `AllowanceBlocked`, unless the call revokes one (amount or `live_until_ledger` of zero). This costs the account the protocols that pull funds through an allowance. Contracts that ask the account to authorize a transfer directly, which is the usual pattern on Soroban, work as before.

This was found and fixed on 2026-12-22. **Accounts created by the registries deployed on 2026-11-10 and 2026-12-21 don't have the guard**, and accounts can't be upgraded.

**Residual, for both.**
- Only a marketplace that makes these checks protects a buyer. In a private sale, the buyer must compare `state` and the balances themself, and nothing makes the payment and the transfer happen together.
- The guard knows the standard functions by name. A token with its own way to delegate spending, under another name, is not covered. Buyers should count only assets they know.
- A position in another contract (a deposit, a vault, a stream) follows that contract's rules. A seller may have named themself its operator or beneficiary. The reference market checks token balances only.

## 2. Ownership cycles

**Risk.** If an account comes to own its own NFT, the owner becomes the account itself and nobody can authorize it again. The same happens if two accounts own each other's NFTs.

**Mitigation.**
- Every NFT transfer that `execute` forwards (SEP-50 `transfer` / `transfer_from`) is checked first. The account walks the chain of Heybe accounts up from the recipient, up to `MAX_CHAIN_DEPTH` (8). It refuses with `SelfTransferBlocked` when the recipient is the NFT's own account, and with `CycleBlocked` when the chain leads back to it. This covers NFTs held inside accounts.
- `__check_auth` applies the same check to every call an auth entry covers. While the NFT contract is itself waiting for this authorization, the account can't call it to walk a chain that leads through the same collection. On this path the check always refuses an NFT's own account, but can miss a longer cycle within one collection.
- `execute`, `lock` and `__check_auth` walk the same chain and fail with `SelfOwned` when the account's NFT is inside the account itself, directly or through other accounts. This prevents infinite recursion and makes the state visible.

**Residual.** An NFT held by a person moves through the NFT contract directly, which is how wallets and marketplaces move NFTs, and Heybe cannot see that call. Such a transfer can still close a cycle; the accounts in it then fail with `SelfOwned`, and the NFTs and everything in their accounts are locked for good. Cycles longer than `MAX_CHAIN_DEPTH` are not detected.

The demo app refuses a hand-over to the NFT's own account. Before any other hand-over it walks the chain of Heybe accounts from the recipient and refuses if it leads back to the NFT. It cannot recognize an account that is not created yet, so a cycle through one is not caught.

A follow-up may add an optional NFT-side extension that refuses transfers into the bound account.

## 3. Burned NFT

**Risk.** If the NFT is burned, `owner_of` fails and the account can never authorize again. Its assets are stuck. Metaplex Core has the same property.

**Mitigation.** Documented. Burning is a deliberate act of the owner, but the owner may not know the account holds assets, and anything sent to the account's address after the burn is lost too. Apps should warn before burning an NFT whose account holds assets. The demo app has no burn action.

**Residual.** Assets sent to the account of a burned NFT are unrecoverable.

## 4. Trusting the NFT contract

**Risk.** The account believes whatever `owner_of` returns. A malicious or upgradeable NFT contract can report any owner.

**Mitigation.** This assumption is inherent to token-bound accounts (ERC-6551 makes the same one). `token()` exposes the bound NFT contract, and the demo shows it on every account. Users should fund accounts only for NFT contracts they trust.

**Residual.** An account is exactly as trustworthy as its NFT contract.

## 5. Code upgrades

**Risk.** If the owner could upgrade the account code, they could swap it right before a sale.

**Mitigation.** No upgrade function in the first version. Every account runs the wasm hash stored in the registry.

**Residual.** Bugs cannot be patched in deployed accounts. Owners would have to move assets to an account created by a new registry.

## 6. Delegation misuse (Path B)

**Risk.** A caller attaches extra or wrong delegates to an auth entry for the account.

**Mitigation.** `__check_auth` accepts exactly one delegate, equal to the current owner. Anything else fails with `InvalidDelegates`. The calls being authorized pass the same guards as in `execute` (allowances and ownership cycles). The host then verifies the owner's signature on the same payload. Nonces and expiration ledgers are enforced by the host as usual.

**Residual.** None known. This is a priority for review.

## 7. Restricted assets

**Risk.** Assets whose issuer sets `AUTH_REQUIRED` cannot be received until the issuer authorizes the account. Clawback-enabled assets can be clawed back from the account.

**Mitigation.** Documented. The demo uses XLM, which has no issuer flags.

## 8. State archival

**Risk.** If the account's instance entry expires, it is archived and the account stops working until it is restored.

**Mitigation.** Every use extends the TTL, and anyone can call `extend_ttl`. Archived entries are restorable with a fee, and balances are not lost.

## 9. Griefing a listing

**Risk.** Someone tries to stop other people's sales, or a seller tries to waste buyers' time.

**Mitigation.** Deposits don't change `state`, and the market accepts more than the buyer expected, so sending dust to an account can't block its sale. Only the owner can move `state`. A seller who does so makes a purchase fail, which costs the buyer the network fee and nothing else.

**Residual.** An account that acts often can keep changing its `state` under its buyers. Its owner can lock it for a short time to sell it.

## 10. Griefing through account creation

**Risk.** Anyone can call `create_account` for any NFT.

**Mitigation.** Creation grants no control. Control always comes from `owner_of`, so an account created by a stranger behaves exactly like one created by the owner. The only cost is the creator's own fee.
