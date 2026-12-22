//! Heybe market: a reference sale contract for NFTs that have a Heybe account.
//!
//! Whoever buys such an NFT is also buying what its account holds, and the
//! seller controls that account until the moment of the sale. So the buyer
//! signs the terms they saw ([`Terms`]: the price, the account's `state` and
//! the balances they expect), and [`HeybeMarket::buy`] reads all of them again
//! in the transaction that pays. If anything differs, the whole transaction
//! fails: the seller isn't paid and the NFT doesn't move.
//!
//! There is no escrow. The NFT stays with the seller, so an agent keeps
//! working while it is for sale, and the market holds only an approval for
//! that one NFT. The approval ends when the listing does, or when the NFT
//! moves.
//!
//! The market takes no fee, holds no funds and has no admin.

#![no_std]

use soroban_sdk::{
    contract, contractclient, contracterror, contractevent, contractimpl, contracttype,
    token::TokenClient, Address, Env, Vec,
};

const DAY_IN_LEDGERS: u32 = 17_280;
const TTL_THRESHOLD: u32 = 30 * DAY_IN_LEDGERS;
const TTL_EXTEND_TO: u32 = 90 * DAY_IN_LEDGERS;

/// Longest listing: about 30 days at 5-second ledgers.
pub const MAX_LISTING_LEDGERS: u32 = 30 * DAY_IN_LEDGERS;

/// Most balances a buyer can pin in one purchase.
pub const MAX_HOLDINGS: u32 = 10;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum MarketError {
    /// There is no live listing for this NFT.
    NotListed = 1,
    /// The caller doesn't own the NFT, or the seller no longer does.
    NotOwner = 2,
    /// The price must be positive.
    InvalidPrice = 3,
    /// The listing must end in the future, at most `MAX_LISTING_LEDGERS` ahead.
    InvalidExpiry = 4,
    /// The NFT's Heybe account hasn't been created yet.
    NoAccount = 5,
    /// The price isn't the one the buyer agreed to.
    PriceChanged = 6,
    /// The account has acted since the buyer looked: its `state` moved.
    StateChanged = 7,
    /// The account holds less of an asset than the buyer expects.
    HoldingsChanged = 8,
    /// The buyer pinned more than `MAX_HOLDINGS` balances.
    TooManyHoldings = 9,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listing {
    pub seller: Address,
    /// In the market's currency.
    pub price: i128,
    /// Last ledger on which the NFT can be bought.
    pub until_ledger: u32,
}

/// A balance the buyer expects the account to hold.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Holding {
    /// A SEP-41 token.
    pub token: Address,
    /// The least the account may hold. More is fine: anyone can send to it.
    pub amount: i128,
}

/// What the buyer saw and agrees to.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Terms {
    pub price: i128,
    /// The account's `state()`.
    pub state: u64,
    pub holdings: Vec<Holding>,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Registry,
    Currency,
    Listing(Address, u32),
}

/// Emitted when an NFT is listed or its listing is replaced.
#[contractevent(topics = ["listed"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Listed {
    #[topic]
    pub nft: Address,
    #[topic]
    pub token_id: u32,
    pub seller: Address,
    pub price: i128,
    pub until_ledger: u32,
}

/// Emitted when a seller takes a listing down.
#[contractevent(topics = ["cancelled"], data_format = "single-value")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cancelled {
    #[topic]
    pub nft: Address,
    #[topic]
    pub token_id: u32,
    pub seller: Address,
}

/// Emitted when an NFT is sold.
#[contractevent(topics = ["sold"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sold {
    #[topic]
    pub nft: Address,
    #[topic]
    pub token_id: u32,
    pub seller: Address,
    pub buyer: Address,
    pub price: i128,
    /// The account that changed hands with the NFT, and its `state`.
    pub account: Address,
    pub state: u64,
}

/// The parts of the Heybe registry the market reads.
#[contractclient(name = "RegistryClient")]
#[allow(dead_code)]
trait Registry {
    fn account_of(env: Env, nft: Address, token_id: u32) -> Address;
    fn is_created(env: Env, nft: Address, token_id: u32) -> bool;
}

/// The part of a Heybe account the market reads.
#[contractclient(name = "AccountClient")]
#[allow(dead_code)]
trait Account {
    fn state(env: Env) -> u64;
}

/// The parts of SEP-50 the market uses.
#[contractclient(name = "NftClient")]
#[allow(dead_code)]
trait Nft {
    fn owner_of(env: Env, token_id: u32) -> Address;
    fn approve(env: Env, approver: Address, approved: Address, token_id: u32, live_until_ledger: u32);
    fn transfer_from(env: Env, spender: Address, from: Address, to: Address, token_id: u32);
}

#[contract]
pub struct HeybeMarket;

#[contractimpl]
impl HeybeMarket {
    /// `registry` says which account belongs to an NFT. `currency` is the
    /// SEP-41 token every price is in.
    pub fn __constructor(env: Env, registry: Address, currency: Address) {
        let storage = env.storage().instance();
        storage.set(&DataKey::Registry, &registry);
        storage.set(&DataKey::Currency, &currency);
        extend_instance(&env);
    }

    /// Lists an NFT, replacing any listing it already has. One signature: the
    /// seller's authorization also covers approving the market for this NFT.
    pub fn list(
        env: Env,
        seller: Address,
        nft: Address,
        token_id: u32,
        price: i128,
        until_ledger: u32,
    ) -> Result<(), MarketError> {
        seller.require_auth();
        if price <= 0 {
            return Err(MarketError::InvalidPrice);
        }
        let now = env.ledger().sequence();
        if until_ledger <= now || until_ledger - now > MAX_LISTING_LEDGERS {
            return Err(MarketError::InvalidExpiry);
        }
        let nft_client = NftClient::new(&env, &nft);
        if nft_client.owner_of(&token_id) != seller {
            return Err(MarketError::NotOwner);
        }
        if !RegistryClient::new(&env, &registry(&env)).is_created(&nft, &token_id) {
            return Err(MarketError::NoAccount);
        }

        nft_client.approve(&seller, &env.current_contract_address(), &token_id, &until_ledger);

        // Temporary storage: the listing disappears by itself, like the approval.
        let key = DataKey::Listing(nft.clone(), token_id);
        let live_for = until_ledger - now;
        env.storage().temporary().set(
            &key,
            &Listing {
                seller: seller.clone(),
                price,
                until_ledger,
            },
        );
        env.storage().temporary().extend_ttl(&key, live_for, live_for);
        extend_instance(&env);

        Listed {
            nft,
            token_id,
            seller,
            price,
            until_ledger,
        }
        .publish(&env);
        Ok(())
    }

    /// Takes a listing down. Only its seller can.
    pub fn cancel(env: Env, nft: Address, token_id: u32) -> Result<(), MarketError> {
        let listing = live_listing(&env, &nft, token_id).ok_or(MarketError::NotListed)?;
        listing.seller.require_auth();
        env.storage()
            .temporary()
            .remove(&DataKey::Listing(nft.clone(), token_id));

        Cancelled {
            nft,
            token_id,
            seller: listing.seller,
        }
        .publish(&env);
        Ok(())
    }

    /// Buys an NFT and, with it, its account. Pays the seller and moves the
    /// NFT in one transaction, and only if the account is still what `terms`
    /// says.
    pub fn buy(
        env: Env,
        buyer: Address,
        nft: Address,
        token_id: u32,
        terms: Terms,
    ) -> Result<(), MarketError> {
        buyer.require_auth();
        if terms.holdings.len() > MAX_HOLDINGS {
            return Err(MarketError::TooManyHoldings);
        }

        let listing = live_listing(&env, &nft, token_id).ok_or(MarketError::NotListed)?;
        if listing.price != terms.price {
            return Err(MarketError::PriceChanged);
        }
        let nft_client = NftClient::new(&env, &nft);
        if nft_client.owner_of(&token_id) != listing.seller {
            return Err(MarketError::NotOwner);
        }

        let account = RegistryClient::new(&env, &registry(&env)).account_of(&nft, &token_id);
        if AccountClient::new(&env, &account).state() != terms.state {
            return Err(MarketError::StateChanged);
        }
        // `state` counts what the account did. Balances can also fall without
        // it acting, for example when an issuer claws an asset back.
        for holding in terms.holdings.iter() {
            if TokenClient::new(&env, &holding.token).balance(&account) < holding.amount {
                return Err(MarketError::HoldingsChanged);
            }
        }

        env.storage()
            .temporary()
            .remove(&DataKey::Listing(nft.clone(), token_id));
        extend_instance(&env);

        TokenClient::new(&env, &currency(&env)).transfer(&buyer, &listing.seller, &listing.price);
        nft_client.transfer_from(
            &env.current_contract_address(),
            &listing.seller,
            &buyer,
            &token_id,
        );

        Sold {
            nft,
            token_id,
            seller: listing.seller,
            buyer,
            price: listing.price,
            account,
            state: terms.state,
        }
        .publish(&env);
        Ok(())
    }

    /// The NFT's listing, if it has a live one. The seller may have moved the
    /// NFT since; `buy` checks that.
    pub fn listing(env: Env, nft: Address, token_id: u32) -> Option<Listing> {
        live_listing(&env, &nft, token_id)
    }

    /// The registry the market looks accounts up in.
    pub fn registry(env: Env) -> Address {
        registry(&env)
    }

    /// The token every price is in.
    pub fn currency(env: Env) -> Address {
        currency(&env)
    }

    /// Extends the market's instance TTL. Anyone may call it.
    pub fn extend_ttl(env: Env) {
        extend_instance(&env);
    }
}

fn live_listing(env: &Env, nft: &Address, token_id: u32) -> Option<Listing> {
    env.storage()
        .temporary()
        .get::<_, Listing>(&DataKey::Listing(nft.clone(), token_id))
        .filter(|l| env.ledger().sequence() <= l.until_ledger)
}

fn registry(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Registry).unwrap()
}

fn currency(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Currency).unwrap()
}

fn extend_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(TTL_THRESHOLD, TTL_EXTEND_TO);
}

#[cfg(test)]
mod test;
