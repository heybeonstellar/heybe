#![cfg(test)]
//! End-to-end tests against the real registry and the compiled account wasm.
//! Most of them are sales that must not go through.
//!
//! Build the wasm first: `stellar contract build` (from `contracts/`).

extern crate std;

use crate::{
    Holding, HeybeMarket, HeybeMarketClient, Listing, MarketError, Sold, Terms, MAX_HOLDINGS,
    MAX_LISTING_LEDGERS,
};
use heybe_account::HeybeAccountClient;
use heybe_registry::{HeybeRegistry, HeybeRegistryClient};
use heybe_test_nft::{HeybeTestNft, HeybeTestNftClient};
use soroban_sdk::{
    symbol_short,
    testutils::{
        Address as _, Events as _, IssuerFlags, Ledger as _, MockAuth, MockAuthInvoke,
    },
    token::{StellarAssetClient, TokenClient},
    vec, Address, Env, Event as _, IntoVal, String, Symbol, Val, Vec,
};

const ACCOUNT_WASM: &[u8] = include_bytes!("../../target/wasm32v1-none/release/heybe_account.wasm");

const NOW: u32 = 1_000;
const UNTIL: u32 = 2_000;
const PRICE: i128 = 300;
const INSIDE: i128 = 500;

struct Sale<'a> {
    env: Env,
    market: HeybeMarketClient<'a>,
    registry: HeybeRegistryClient<'a>,
    nft: HeybeTestNftClient<'a>,
    account: HeybeAccountClient<'a>,
    xlm: TokenClient<'a>,
    xlm_admin: StellarAssetClient<'a>,
    token_id: u32,
    seller: Address,
    buyer: Address,
}

/// An NFT whose account holds `INSIDE`, and a buyer who has 1,000. Not listed.
fn unlisted<'a>() -> Sale<'a> {
    let env = Env::default();
    env.ledger().set_sequence_number(NOW);
    env.mock_all_auths();

    let wasm_hash = env.deployer().upload_contract_wasm(ACCOUNT_WASM);
    let registry = HeybeRegistryClient::new(&env, &env.register(HeybeRegistry, (wasm_hash,)));
    let nft_id = env.register(
        HeybeTestNft,
        (
            String::from_str(&env, "https://heybe.example/"),
            String::from_str(&env, "Heybe Test"),
            String::from_str(&env, "HBT"),
        ),
    );
    let nft = HeybeTestNftClient::new(&env, &nft_id);
    let xlm_asset = env.register_stellar_asset_contract_v2(Address::generate(&env));
    xlm_asset.issuer().set_flag(IssuerFlags::RevocableFlag);
    xlm_asset.issuer().set_flag(IssuerFlags::ClawbackEnabledFlag);
    let xlm_admin = StellarAssetClient::new(&env, &xlm_asset.address());
    let market_id = env.register(HeybeMarket, (registry.address.clone(), xlm_asset.address()));

    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    let token_id = nft.mint(&seller);
    let account_id = registry.create_account(&nft_id, &token_id);
    xlm_admin.mint(&account_id, &INSIDE);
    xlm_admin.mint(&buyer, &1_000);

    Sale {
        market: HeybeMarketClient::new(&env, &market_id),
        account: HeybeAccountClient::new(&env, &account_id),
        xlm: TokenClient::new(&env, &xlm_asset.address()),
        registry,
        nft,
        xlm_admin,
        token_id,
        seller,
        buyer,
        env,
    }
}

fn listed<'a>() -> Sale<'a> {
    let s = unlisted();
    s.market
        .list(&s.seller, &s.nft.address, &s.token_id, &PRICE, &UNTIL);
    s
}

impl Sale<'_> {
    /// What a buyer sees right now.
    fn terms(&self) -> Terms {
        Terms {
            price: self
                .market
                .listing(&self.nft.address, &self.token_id)
                .map_or(PRICE, |l| l.price),
            state: self.account.state(),
            holdings: vec![
                &self.env,
                Holding {
                    token: self.xlm.address.clone(),
                    amount: self.xlm.balance(&self.account.address),
                },
            ],
        }
    }

    fn buy(&self, terms: &Terms) -> Option<MarketError> {
        match self
            .market
            .try_buy(&self.buyer, &self.nft.address, &self.token_id, terms)
        {
            Ok(_) => None,
            Err(Ok(e)) => Some(e),
            Err(Err(e)) => panic!("not a market error: {e:?}"),
        }
    }

    fn pay_from_account(&self, to: &Address, amount: i128) {
        let args: Vec<Val> =
            (self.account.address.clone(), to.clone(), amount).into_val(&self.env);
        self.account
            .execute(&self.xlm.address, &symbol_short!("transfer"), &args);
    }

    /// The sale didn't happen: nobody paid, the NFT stayed.
    fn assert_unsold(&self) {
        assert_eq!(self.nft.owner_of(&self.token_id), self.seller);
        assert_eq!(self.xlm.balance(&self.buyer), 1_000);
    }
}

// ---------------------------------------------------------------------------
// A sale
// ---------------------------------------------------------------------------

#[test]
fn sells_the_nft_with_everything_in_its_account() {
    let s = listed();
    assert_eq!(
        s.market.listing(&s.nft.address, &s.token_id),
        Some(Listing {
            seller: s.seller.clone(),
            price: PRICE,
            until_ledger: UNTIL,
        })
    );
    // No escrow: the seller still owns it.
    assert_eq!(s.nft.owner_of(&s.token_id), s.seller);

    let terms = s.terms();
    s.market
        .buy(&s.buyer, &s.nft.address, &s.token_id, &terms);
    let sold = Sold {
        nft: s.nft.address.clone(),
        token_id: s.token_id,
        seller: s.seller.clone(),
        buyer: s.buyer.clone(),
        price: PRICE,
        account: s.account.address.clone(),
        state: 0,
    };
    assert_eq!(
        s.env.events().all().filter_by_contract(&s.market.address),
        std::vec![sold.to_xdr(&s.env, &s.market.address)]
    );

    assert_eq!(s.xlm.balance(&s.seller), PRICE);
    assert_eq!(s.xlm.balance(&s.buyer), 1_000 - PRICE);
    assert_eq!(s.nft.owner_of(&s.token_id), s.buyer);
    assert_eq!(s.account.owner(), s.buyer);
    assert_eq!(s.xlm.balance(&s.account.address), INSIDE);
    assert_eq!(s.xlm.balance(&s.market.address), 0);
    assert_eq!(s.market.listing(&s.nft.address, &s.token_id), None);

    // The buyer can spend what they bought.
    s.pay_from_account(&s.buyer, INSIDE);
    assert_eq!(s.xlm.balance(&s.buyer), 1_000 - PRICE + INSIDE);
}

#[test]
fn listing_and_buying_take_one_signature_each() {
    // Exact authorizations, no mock_all_auths: this is what a wallet signs.
    let s = unlisted();
    let nft = s.nft.address.clone();
    s.env.mock_auths(&[MockAuth {
        address: &s.seller,
        invoke: &MockAuthInvoke {
            contract: &s.market.address,
            fn_name: "list",
            args: (s.seller.clone(), nft.clone(), s.token_id, PRICE, UNTIL).into_val(&s.env),
            sub_invokes: &[MockAuthInvoke {
                contract: &nft,
                fn_name: "approve",
                args: (s.seller.clone(), s.market.address.clone(), s.token_id, UNTIL)
                    .into_val(&s.env),
                sub_invokes: &[],
            }],
        },
    }]);
    s.market.list(&s.seller, &nft, &s.token_id, &PRICE, &UNTIL);

    let terms = s.terms();
    s.env.mock_auths(&[MockAuth {
        address: &s.buyer,
        invoke: &MockAuthInvoke {
            contract: &s.market.address,
            fn_name: "buy",
            args: (s.buyer.clone(), nft.clone(), s.token_id, terms.clone()).into_val(&s.env),
            sub_invokes: &[MockAuthInvoke {
                contract: &s.xlm.address,
                fn_name: "transfer",
                args: (s.buyer.clone(), s.seller.clone(), PRICE).into_val(&s.env),
                sub_invokes: &[],
            }],
        },
    }]);
    s.market.buy(&s.buyer, &nft, &s.token_id, &terms);
    assert_eq!(s.nft.owner_of(&s.token_id), s.buyer);
}

#[test]
fn the_account_keeps_working_while_listed() {
    let s = listed();
    s.pay_from_account(&s.seller, 20);

    // A buyer who looks now sees the new state and can buy.
    assert_eq!(s.buy(&s.terms()), None);
    assert_eq!(s.xlm.balance(&s.account.address), INSIDE - 20);
}

#[test]
fn a_deposit_does_not_stop_a_sale() {
    // Otherwise anyone could block sales by sending dust to the account.
    let s = listed();
    let terms = s.terms();
    s.xlm_admin.mint(&s.account.address, &1);
    assert_eq!(s.buy(&terms), None);
}

// ---------------------------------------------------------------------------
// A dishonest seller
// ---------------------------------------------------------------------------

#[test]
fn emptying_the_account_before_the_sale_stops_it() {
    let s = listed();
    let seen = s.terms();
    s.pay_from_account(&s.seller, INSIDE);

    assert_eq!(s.buy(&seen), Some(MarketError::StateChanged));
    s.assert_unsold();
}

#[test]
fn taking_funds_out_and_putting_them_back_still_stops_it() {
    let s = listed();
    let seen = s.terms();
    s.pay_from_account(&s.seller, INSIDE);
    s.xlm.transfer(&s.seller, &s.account.address, &INSIDE);
    assert_eq!(s.terms().holdings, seen.holdings);

    assert_eq!(s.buy(&seen), Some(MarketError::StateChanged));
    s.assert_unsold();
}

#[test]
fn relisting_an_emptied_account_does_not_fool_the_buyer() {
    let s = listed();
    let seen = s.terms();
    s.market.cancel(&s.nft.address, &s.token_id);
    s.pay_from_account(&s.seller, INSIDE);
    s.market
        .list(&s.seller, &s.nft.address, &s.token_id, &PRICE, &UNTIL);

    assert_eq!(s.buy(&seen), Some(MarketError::StateChanged));
    s.assert_unsold();
}

#[test]
fn a_seller_cannot_empty_the_account_after_the_sale() {
    let s = listed();
    // An allowance to themself would survive the sale. The account refuses it.
    let approve: Vec<Val> =
        (s.account.address.clone(), s.seller.clone(), INSIDE, UNTIL).into_val(&s.env);
    assert!(s
        .account
        .try_execute(&s.xlm.address, &symbol_short!("approve"), &approve)
        .is_err());

    assert_eq!(s.buy(&s.terms()), None);
    assert!(s
        .xlm
        .try_transfer_from(&s.seller, &s.account.address, &s.seller, &INSIDE)
        .is_err());
    assert_eq!(s.xlm.balance(&s.account.address), INSIDE);
}

#[test]
fn raising_the_price_stops_the_sale() {
    let s = listed();
    let seen = s.terms();
    s.market
        .list(&s.seller, &s.nft.address, &s.token_id, &(PRICE + 1), &UNTIL);

    assert_eq!(s.buy(&seen), Some(MarketError::PriceChanged));
    s.assert_unsold();
}

#[test]
fn a_lock_after_the_buyer_looked_stops_the_sale() {
    // The buyer would get an account they can't use until the lock ends.
    let s = listed();
    let seen = s.terms();
    s.account.lock(&(NOW + 500_000));
    assert_eq!(s.buy(&seen), Some(MarketError::StateChanged));
}

#[test]
fn a_balance_that_fell_without_the_account_acting_stops_the_sale() {
    let s = listed();
    let seen = s.terms();
    // The issuer claws back: `state` doesn't move, the balance does.
    s.xlm_admin.clawback(&s.account.address, &1);
    assert_eq!(s.account.state(), seen.state);

    assert_eq!(s.buy(&seen), Some(MarketError::HoldingsChanged));
    s.assert_unsold();
}

// ---------------------------------------------------------------------------
// Listings that are no longer good
// ---------------------------------------------------------------------------

#[test]
fn a_moved_nft_cannot_be_bought_even_if_it_comes_back() {
    let s = listed();
    let friend = Address::generate(&s.env);
    s.nft.transfer(&s.seller, &friend, &s.token_id);
    assert_eq!(s.buy(&s.terms()), Some(MarketError::NotOwner));

    // Back with the seller, the approval is gone: the transfer cleared it.
    s.nft.transfer(&friend, &s.seller, &s.token_id);
    assert!(s
        .market
        .try_buy(&s.buyer, &s.nft.address, &s.token_id, &s.terms())
        .is_err());
    s.assert_unsold();
}

#[test]
fn a_listing_ends_after_its_last_ledger() {
    let s = listed();
    s.env.ledger().set_sequence_number(UNTIL);
    assert!(s.market.listing(&s.nft.address, &s.token_id).is_some());
    s.env.ledger().set_sequence_number(UNTIL + 1);
    assert_eq!(s.market.listing(&s.nft.address, &s.token_id), None);
    assert_eq!(s.buy(&s.terms()), Some(MarketError::NotListed));
}

#[test]
fn buys_on_the_last_ledger() {
    let s = listed();
    s.env.ledger().set_sequence_number(UNTIL);
    assert_eq!(s.buy(&s.terms()), None);
}

#[test]
fn a_cancelled_listing_cannot_be_bought() {
    let s = listed();
    s.market.cancel(&s.nft.address, &s.token_id);
    assert_eq!(s.buy(&s.terms()), Some(MarketError::NotListed));
    assert_eq!(
        s.market.try_cancel(&s.nft.address, &s.token_id),
        Err(Ok(MarketError::NotListed))
    );
}

#[test]
fn only_the_seller_can_cancel() {
    let s = listed();
    s.env.mock_auths(&[MockAuth {
        address: &s.buyer,
        invoke: &MockAuthInvoke {
            contract: &s.market.address,
            fn_name: "cancel",
            args: (s.nft.address.clone(), s.token_id).into_val(&s.env),
            sub_invokes: &[],
        },
    }]);
    assert!(s.market.try_cancel(&s.nft.address, &s.token_id).is_err());
    assert!(s.market.listing(&s.nft.address, &s.token_id).is_some());
}

#[test]
fn cannot_be_sold_twice() {
    let s = listed();
    let terms = s.terms();
    assert_eq!(s.buy(&terms), None);
    assert_eq!(s.buy(&terms), Some(MarketError::NotListed));
}

// ---------------------------------------------------------------------------
// Bad input
// ---------------------------------------------------------------------------

#[test]
fn refuses_bad_listings() {
    let s = unlisted();
    let nft = &s.nft.address;
    let list = |who: &Address, id: u32, price: i128, until: u32| {
        s.market.try_list(who, nft, &id, &price, &until).err()
    };
    let is = |e: MarketError| Some(Ok(e));

    assert_eq!(list(&s.seller, s.token_id, 0, UNTIL), is(MarketError::InvalidPrice));
    assert_eq!(list(&s.seller, s.token_id, -1, UNTIL), is(MarketError::InvalidPrice));
    assert_eq!(list(&s.seller, s.token_id, PRICE, NOW), is(MarketError::InvalidExpiry));
    assert_eq!(
        list(&s.seller, s.token_id, PRICE, NOW + MAX_LISTING_LEDGERS + 1),
        is(MarketError::InvalidExpiry)
    );
    assert_eq!(list(&s.buyer, s.token_id, PRICE, UNTIL), is(MarketError::NotOwner));

    let bare = s.nft.mint(&s.seller);
    assert!(!s.registry.is_created(nft, &bare));
    assert_eq!(list(&s.seller, bare, PRICE, UNTIL), is(MarketError::NoAccount));

    // The longest allowed listing works.
    assert_eq!(list(&s.seller, s.token_id, PRICE, NOW + MAX_LISTING_LEDGERS), None);
}

#[test]
fn a_buyer_without_the_money_changes_nothing() {
    let s = unlisted();
    s.market
        .list(&s.seller, &s.nft.address, &s.token_id, &1_001, &UNTIL);
    assert!(s
        .market
        .try_buy(&s.buyer, &s.nft.address, &s.token_id, &s.terms())
        .is_err());
    s.assert_unsold();
    assert!(s.market.listing(&s.nft.address, &s.token_id).is_some());
}

#[test]
fn limits_how_many_balances_a_buyer_can_pin() {
    let s = listed();
    let mut terms = s.terms();
    let one = terms.holdings.get(0).unwrap();
    while terms.holdings.len() < MAX_HOLDINGS + 1 {
        terms.holdings.push_back(one.clone());
    }
    assert_eq!(s.buy(&terms), Some(MarketError::TooManyHoldings));
    terms.holdings.pop_back();
    assert_eq!(s.buy(&terms), None);
}

#[test]
fn an_nft_held_inside_an_account_must_come_out_before_it_is_listed() {
    // Listing needs an NFT approval, and accounts never grant one.
    let s = unlisted();
    let held = s.nft.mint(&s.account.address);
    s.registry.create_account(&s.nft.address, &held);
    let args: Vec<Val> = (
        s.account.address.clone(),
        s.nft.address.clone(),
        held,
        PRICE,
        UNTIL,
    )
        .into_val(&s.env);
    s.env.mock_auths(&[MockAuth {
        address: &s.seller,
        invoke: &MockAuthInvoke {
            contract: &s.account.address,
            fn_name: "execute",
            args: (s.market.address.clone(), Symbol::new(&s.env, "list"), args.clone())
                .into_val(&s.env),
            sub_invokes: &[],
        },
    }]);
    assert!(s
        .account
        .try_execute(&s.market.address, &Symbol::new(&s.env, "list"), &args)
        .is_err());
    assert_eq!(s.market.listing(&s.nft.address, &held), None);
}
