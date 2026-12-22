# Auth flows

A Heybe account can act in two ways. Both end with the same rule: only the current owner of the bound NFT can make the account do anything.

## Path A: `execute`

The owner sends a transaction that calls the account:

```
owner signs:  account.execute(target, func, args)
```

1. The account reads `owner = nft.owner_of(token_id)`.
2. It rejects the call if the account is locked, if `owner` is the account itself, or if the call would grant an allowance or close an ownership cycle.
3. It calls `owner.require_auth()`. The owner's signature on the transaction satisfies this, as with any Soroban call.
4. It increments `state` and emits `executed`.
5. It calls `target.func(args)`.

If the target calls `require_auth` on the account (for example `xlm.transfer(from = account, ...)`), Soroban approves it automatically, because the account is the contract that directly invoked the target. No auth entry for the account is needed.

**Example: binding the account as a stellar-8004 agent wallet.**

```
owner signs:
  account.execute(
    identity_registry,
    "set_agent_wallet",
    [caller = owner, agent_id = 7, new_wallet = account]
  )
```

`set_agent_wallet` requires both `caller.require_auth()` and `new_wallet.require_auth()`:

- `caller` is the owner, who signed the transaction.
- `new_wallet` is the account, which is the direct invoker.

Both checks pass. This path works with Freighter and every other wallet today.

## Path B: CAP-71 delegation

Sometimes the account must authorize in a call it did not start. Two examples: a contract further down the call tree asks for the account's auth, or the account is used as a login identity. In those cases Soroban calls the account's `__check_auth`.

```mermaid
sequenceDiagram
    participant W as Owner wallet
    participant T as Target contract
    participant H as Soroban host
    participant A as Heybe account
    participant N as NFT contract

    W->>T: transaction + auth entry for A (delegate = owner, owner's signature)
    T->>H: require_auth(A)
    H->>A: __check_auth(payload, (), contexts)
    A->>N: owner_of(token_id)
    N-->>A: owner
    A->>A: delegates == [owner]? not locked? owner != self? calls allowed?
    A->>H: delegate_auth(owner)
    H->>H: verify owner's signature on the same payload
```

The auth entry uses the CAP-71 credential type `SOROBAN_CREDENTIALS_ADDRESS_WITH_DELEGATES`:

```
SorobanAddressCredentialsWithDelegates {
  addressCredentials: { address: <account>, nonce, signatureExpirationLedger, signature: Void },
  delegates: [
    { address: <owner>, signature: <owner's signature>, nestedDelegates: [] }
  ]
}
```

- The account verifies no signature of its own, so its own `signature` is `Void`.
- If the owner is a `G...` account, its delegate signature is a normal ed25519 Stellar signature over the shared payload.
- If the owner is a `C...` smart wallet (for example a passkey wallet), the host runs that wallet's own `__check_auth`. It may carry its own `nestedDelegates`.
- One auth entry covers the whole chain. Before CAP-71, the same delegation needed `require_auth_for_args` inside `__check_auth`, with a separate auth entry and nonce for the owner.

### Simulation

CAP-71 notes that simulation does not enter `__check_auth`, so delegated auth still takes two simulation passes:

1. Simulate to record the account's auth entry.
2. Fill in the owner as a delegate and sign.
3. Simulate again to get final resource numbers.

The demo app and SDK wrap this in one helper.

## Spike results (Nov 10, 2026)

| Question | Result | Evidence |
|---|---|---|
| Does the Stellar Asset Contract accept a transfer to the account address before `create_account` runs? | **Yes.** The balance is there once the account is deployed, and the account can spend it. | Test `funds_sent_before_deployment_arrive`; testnet step `fund_before_deploy` in [EVIDENCE.md](../EVIDENCE.md) |
| Does `set_auths` with `AddressWithDelegates` exercise the full Path B in `soroban-sdk` 28 tests, including a storage write inside `__check_auth`? | **Yes.** `__check_auth` runs, the `state` write persists, and non-owner, extra and missing delegates are rejected. | `path_b_*` tests in `contracts/account/src/test.rs` and `contracts/registry/src/test.rs` |
| Can `@stellar/stellar-sdk` 17.4 build an `AddressWithDelegates` entry that a `G...` key signs and testnet accepts? | **Yes.** The SDK ships `buildWithDelegatesEntry` and `authorizeEntry(..., forAddress)`. The on-chain transaction carries `addressWithDelegates` credentials for the account, with the owner's delegate signature. | Testnet step `path_b_delegated`; helper `invokeDelegated` in `scripts/lib/heybe.ts` |
| Can Freighter's `signAuthEntry` produce the delegate signature? | **Not tested yet.** It needs a browser and is part of the web demo. | — |

Notes from the spikes:

- `soroban-sdk` 28 only builds contract wasm through `stellar contract build` (stellar-cli 25.2+). Plain `cargo build --target wasm32v1-none` fails by design.
- Simulation in recording mode does not fail when a required signature is missing. It lists the signature instead. The rejection scripts use that to submit transactions that fail on chain, which leaves public proof.
- During `execute`, a contract the account calls directly gets the account's authorization for free. A contract deeper in the call tree that requires the account's auth is not covered by Path A. That case needs a CAP-71 entry for the account and is untested.
