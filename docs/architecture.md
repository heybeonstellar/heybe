# Architecture

> Describes the v0 contracts in `contracts/`, deployed on testnet.

## Components

```mermaid
flowchart LR
    Owner["Owner wallet<br/>(G account or passkey)"]
    Registry["Heybe Registry"]
    Account["Heybe Account<br/>(one per NFT)"]
    NFT["NFT contract<br/>(SEP-50, unchanged)"]
    SAC["Stellar Asset Contracts<br/>(XLM, USDC, ...)"]
    Target["Other contracts<br/>(stellar-8004, Blend, games)"]

    Registry -- "deploys with salt = sha256(nft, id)" --> Account
    Account -- "owner_of(id)" --> NFT
    Owner -- "signs" --> Account
    Account -- "holds balances, transfers" --> SAC
    Account -- "execute / require_auth" --> Target
```

| Component | Role | New code? |
|---|---|---|
| Registry | Computes account addresses and deploys accounts | Yes |
| Account | Holds assets, executes calls, authorizes as the NFT owner | Yes |
| Market | Reference sale contract: checks the account before the buyer pays | Yes, optional |
| NFT contract | Source of truth for ownership | No |
| Stellar Asset Contracts | Keep the account's XLM / USDC balances | No |

## Address derivation

One account per NFT. The registry builds the salt as:

```
salt = sha256( xdr(nft_contract_address) || be_bytes_u32(token_id) )
```

and deploys with `env.deployer().with_current_contract(salt)`. The resulting contract id depends only on the network, the registry address and the salt. It can be computed:

- on chain with `deployed_address()` (`Registry::account_of`), and
- off chain by hashing the same `ContractIdPreimage` (planned in the TypeScript SDK).

Because the network id is part of the contract id, no separate chain id is needed.

## Ownership resolution

The account stores only `(nft_contract, token_id)`. It never stores an owner. Every `execute` and every `__check_auth` calls `nft_contract.owner_of(token_id)`.

- Transferring the NFT moves control with no Heybe transaction.
- If the NFT contract cannot return an owner (for example, the token was burned), the account cannot authorize anything. See the [threat model](threat-model.md).

## Asset custody

The account is a contract address, so the Stellar Asset Contract keeps its balances in contract data instead of trustlines:

- XLM and issued assets can be sent to the account directly; no trustline is created.
- If an issuer sets `AUTH_REQUIRED`, the issuer must call `set_authorized` for the account before it can receive a balance.
- Other NFTs are held the normal way: the NFT contract records the account as the owner.

## Lifecycle

```mermaid
sequenceDiagram
    participant Ali
    participant Registry
    participant Account
    participant NFT as NFT contract
    participant XLM as XLM (SAC)
    participant Ayse as Ayşe

    Ali->>NFT: mint / register (token 7)
    Ali->>Registry: account_of(nft, 7)
    Registry-->>Ali: C...ADDR (not yet deployed)
    Ali->>Registry: create_account(nft, 7)
    Registry->>Account: deploy at C...ADDR
    Ali->>XLM: transfer(Ali -> Account, 100)
    Ali->>Account: execute(XLM, transfer, [Account, Bob, 10])
    Account->>NFT: owner_of(7) = Ali ✔
    Ali->>NFT: transfer(Ali -> Ayşe, 7)
    Ayse->>Account: execute(...)
    Account->>NFT: owner_of(7) = Ayşe ✔
    Ali-xAccount: execute(...) rejected
```

## A sale

The [reference market](interface.md#market-reference) settles a sale in one transaction. The seller keeps the NFT, and the account keeps working, until that moment.

```mermaid
sequenceDiagram
    participant Seller
    participant Market
    participant Account
    participant NFT as NFT contract
    participant Buyer

    Seller->>Market: list(nft, 7, 25 XLM, until)
    Market->>NFT: approve(market, 7)
    Buyer->>Account: state(), balances (read only)
    Buyer->>Market: buy(nft, 7, terms: 25 XLM, state 1, 9 XLM inside)
    Market->>NFT: owner_of(7) = seller?
    Market->>Account: state() = 1?
    Market->>Account: balance >= 9 XLM?
    alt everything matches
        Market->>Seller: 25 XLM from the buyer
        Market->>NFT: transfer_from(seller -> buyer, 7)
    else anything changed
        Market--xBuyer: the whole transaction fails, nothing moves
    end
```

## Storage and TTL

| Contract | Storage | Contents |
|---|---|---|
| Registry | instance | account wasm hash |
| Registry | persistent | `Created(nft, id)` → account address |
| Account | instance | `nft`, `token_id`, `state` counter, `locked_until` |
| Market | instance | registry, currency |
| Market | temporary | `Listing(nft, id)`, gone soon after it expires |

The account extends its instance TTL whenever it is used, and anyone can call `extend_ttl`. Archived entries can be restored, so assets are never lost to archival. Restoring costs a fee.

## Upgradeability

None in the first version. The account code is fixed at deployment. An owner who could swap the code could also swap it right before selling the NFT, which would defeat the sale protections. Upgrade paths will be considered only after a security review.
