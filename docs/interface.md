# Contract interface (v0)

> Implemented in `contracts/` and deployed on testnet ([EVIDENCE.md](../EVIDENCE.md)). Not yet tagged or audited, so names and error codes may still change. Token ids are `u32`, matching OpenZeppelin's SEP-50 implementation.

## Registry

```rust
/// Deploys one Heybe account per (nft, token_id).
pub trait HeybeRegistry {
    /// Stores the wasm hash of the account contract. Called once at deploy.
    fn __constructor(env: Env, account_wasm_hash: BytesN<32>);

    /// Deterministic account address for an NFT. Works before the account exists.
    fn account_of(env: Env, nft: Address, token_id: u32) -> Address;

    /// Deploys the account for an NFT and returns its address.
    /// Permissionless: anyone may call it. Creating an account grants no control.
    /// Errors: AlreadyCreated.
    fn create_account(env: Env, nft: Address, token_id: u32) -> Result<Address, RegistryError>;

    /// True once create_account has succeeded for this NFT.
    fn is_created(env: Env, nft: Address, token_id: u32) -> bool;

    /// The wasm hash every account is deployed from.
    fn account_wasm_hash(env: Env) -> BytesN<32>;

    /// Extends the registry's instance TTL. Anyone may call it.
    fn extend_ttl(env: Env);
}
```

### Registry errors

| Code | Name | When |
|---|---|---|
| 1 | `AlreadyCreated` | `create_account` called twice for the same NFT |

### Registry events

| Topics | Data | When |
|---|---|---|
| `("created", nft: Address, token_id: u32)` | `account: Address` | An account was deployed |

## Account

```rust
/// A smart-contract account controlled by the current owner of one NFT.
pub trait HeybeAccount {
    /// Binds the account to an NFT. Called by the registry at deployment.
    fn __constructor(env: Env, nft: Address, token_id: u32);

    /// The NFT this account is bound to.
    fn token(env: Env) -> (Address, u32);

    /// Current owner, read live from nft.owner_of(token_id).
    fn owner(env: Env) -> Address;

    /// Increments on every execute, successful __check_auth and lock.
    /// Marketplaces compare it before and after a sale (see threat model).
    fn state(env: Env) -> u64;

    /// Ledger sequence until which the account is locked (0 = never locked).
    fn locked_until(env: Env) -> u32;

    /// Path A. Calls `func` on `target` with `args` as this account.
    /// Requires the current owner's auth.
    /// Errors: Locked, SelfOwned, SelfTransferBlocked, CycleBlocked,
    /// AllowanceBlocked.
    fn execute(env: Env, target: Address, func: Symbol, args: Vec<Val>) -> Result<Val, AccountError>;

    /// Locks the account until `until_ledger`. While locked, execute and
    /// __check_auth fail. A lock can be extended but never shortened.
    /// Requires the current owner's auth.
    /// Errors: SelfOwned, InvalidLock.
    fn lock(env: Env, until_ledger: u32) -> Result<(), AccountError>;

    /// Extends the account's instance TTL. Anyone may call it.
    fn extend_ttl(env: Env);
}

/// Path B (CAP-71). Implemented through soroban_sdk::auth::CustomAccountInterface.
impl CustomAccountInterface for Account {
    type Signature = ();            // the account verifies no signature itself
    type Error = AccountError;

    /// Accepts exactly one delegated signer: the current NFT owner.
    /// Then calls env.custom_account().delegate_auth(&owner).
    /// The authorized calls pass the same guards as in execute.
    /// Errors: Locked, SelfOwned, InvalidDelegates, SelfTransferBlocked,
    /// CycleBlocked, AllowanceBlocked.
    fn __check_auth(
        env: Env,
        signature_payload: Hash<32>,
        signatures: (),
        auth_contexts: Vec<Context>,
    ) -> Result<(), AccountError>;
}
```

### Account errors

| Code | Name | When |
|---|---|---|
| 1 | `Locked` | The current ledger is before `locked_until` |
| 2 | `SelfOwned` | The account's NFT is inside the account itself, directly or through a chain of accounts (the account would be unreachable) |
| 3 | `SelfTransferBlocked` | `execute` tries to send an NFT into that NFT's own account |
| 4 | `InvalidDelegates` | Path B auth entry carries delegates other than exactly `[owner]` |
| 5 | `InvalidLock` | `until_ledger` is not after the current lock, is in the past, or is too far ahead |
| 6 | `CycleBlocked` | `execute` tries to send an NFT into an account whose chain of owners leads back to that NFT's account |
| 7 | `AllowanceBlocked` | `approve` or `approve_for_all` would let someone else move what the account holds. Revoking (amount or `live_until_ledger` of zero) is allowed |

### Account events

| Topics | Data | When |
|---|---|---|
| `("executed", target: Address, func: Symbol)` | `state: u64` | `execute` succeeded |
| `("locked",)` | `until_ledger: u32` | `lock` succeeded |

### Limits

- `MAX_LOCK_LEDGERS = 535_680`, about 31 days at 5-second ledgers. This keeps a lost lock from freezing an account for a long time.
- `MAX_CHAIN_DEPTH = 8`: how many accounts up a chain of nested accounts the cycle checks look. Deeper nesting is allowed; a cycle longer than this is not detected.
- The self-transfer check covers the bound NFT's SEP-50 functions:
  - `transfer(from, to, token_id)`, checking argument index 1
  - `transfer_from(spender, from, to, token_id)`, checking argument index 2

## Market (reference)

`contracts/market` sells an NFT together with its Heybe account. It shows the checks any marketplace should make. It has no admin and no fee, and it never holds the NFT or the money.

```rust
/// What the buyer saw and agrees to. `buy` fails if any of it changed.
struct Terms { price: i128, state: u64, holdings: Vec<Holding> }
/// The account must hold at least `amount` of `token`.
struct Holding { token: Address, amount: i128 }
struct Listing { seller: Address, price: i128, until_ledger: u32 }

pub trait HeybeMarket {
    /// Prices are in `currency`, a SEP-41 token.
    fn __constructor(env: Env, registry: Address, currency: Address);

    /// Lists an NFT, replacing its earlier listing. Requires the seller's auth,
    /// which also covers nft.approve(market). The NFT stays with the seller.
    /// Errors: InvalidPrice, InvalidExpiry, NotOwner, NoAccount.
    fn list(env: Env, seller: Address, nft: Address, token_id: u32, price: i128, until_ledger: u32) -> Result<(), MarketError>;

    /// Takes a listing down. Requires the seller's auth. Errors: NotListed.
    fn cancel(env: Env, nft: Address, token_id: u32) -> Result<(), MarketError>;

    /// Checks `terms`, pays the seller and moves the NFT, all or nothing.
    /// Errors: NotListed, PriceChanged, NotOwner, StateChanged,
    /// HoldingsChanged, TooManyHoldings.
    fn buy(env: Env, buyer: Address, nft: Address, token_id: u32, terms: Terms) -> Result<(), MarketError>;

    fn listing(env: Env, nft: Address, token_id: u32) -> Option<Listing>;
    fn registry(env: Env) -> Address;
    fn currency(env: Env) -> Address;
    fn extend_ttl(env: Env);
}
```

### Market errors

| Code | Name | When |
|---|---|---|
| 1 | `NotListed` | No live listing: never listed, sold, cancelled or expired |
| 2 | `NotOwner` | `list` by someone who doesn't own the NFT, or `buy` after the seller moved it |
| 3 | `InvalidPrice` | The price isn't positive |
| 4 | `InvalidExpiry` | `until_ledger` isn't in the future, or is more than `MAX_LISTING_LEDGERS` ahead |
| 5 | `NoAccount` | The NFT's Heybe account hasn't been created |
| 6 | `PriceChanged` | The price isn't the one in `terms` |
| 7 | `StateChanged` | The account has acted since the buyer looked |
| 8 | `HoldingsChanged` | The account holds less of an asset than `terms` says |
| 9 | `TooManyHoldings` | `terms` pins more than `MAX_HOLDINGS` balances |

### Market events

| Topics | Data | When |
|---|---|---|
| `("listed", nft: Address, token_id: u32)` | `{ seller, price, until_ledger }` | `list` succeeded |
| `("cancelled", nft: Address, token_id: u32)` | `seller: Address` | `cancel` succeeded |
| `("sold", nft: Address, token_id: u32)` | `{ seller, buyer, price, account, state }` | `buy` succeeded |

### Market limits

- `MAX_LISTING_LEDGERS = 518_400`, about 30 days at 5-second ledgers.
- `MAX_HOLDINGS = 10`.
- An NFT held inside a Heybe account can't be listed from there, because listing needs an NFT approval and accounts never grant one. Take it out first.

## Storage keys

```rust
#[contracttype]
enum RegistryKey { AccountWasm, Created(Address, u32) }

#[contracttype]
enum AccountKey { Nft, TokenId, State, LockedUntil }

#[contracttype]
enum MarketKey { Registry, Currency, Listing(Address, u32) } // Listing is temporary storage
```
