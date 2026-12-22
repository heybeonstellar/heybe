//! Heybe account: a token-bound account for Soroban.
//!
//! The account is bound to one NFT `(nft, token_id)`. It never stores an owner.
//! Every authorization reads `nft.owner_of(token_id)` and accepts only that
//! address, so control moves together with the NFT.
//!
//! Two ways to use it:
//! - Path A, [`HeybeAccount::execute`]: the owner signs a call that the account
//!   forwards to a target contract. Works with any wallet.
//! - Path B, `__check_auth`: the account is a CAP-71 custom account that
//!   delegates authentication to the current owner with `delegate_auth`.
//!
//! Ownership cycles. An NFT inside its own account, or NFTs inside each
//! other's accounts, leave nobody who can authorize them. `execute` refuses
//! NFT transfers that would close such a cycle, looking up the chain of
//! accounts from the recipient, and an account caught in one fails with
//! `SelfOwned` instead of recursing. Transfers made directly through the NFT
//! contract never reach Heybe and cannot be refused here.
//!
//! Allowances. An allowance is spent with the spender's signature alone, so
//! one granted before a sale would let the seller empty the account after it,
//! through a lock and without moving `state`. The account therefore never
//! grants one: both paths refuse `approve` and `approve_for_all`, except to
//! revoke.

#![no_std]

use soroban_sdk::{
    auth::{Context, ContractContext, CustomAccountInterface},
    contract, contracterror, contractevent, contractimpl, contracttype,
    crypto::Hash,
    symbol_short, vec, Address, Env, Error, Executable, IntoVal, Symbol, TryFromVal, Val, Vec,
};

/// Longest lock an owner can set: about 31 days at 5-second ledgers.
pub const MAX_LOCK_LEDGERS: u32 = 535_680;

/// How many accounts up a chain of accounts inside accounts the cycle checks
/// look. Deeper nesting is allowed, but a cycle longer than this is not seen.
pub const MAX_CHAIN_DEPTH: u32 = 8;

/// Instance TTL is extended once it drops below ~30 days, up to ~90 days.
const DAY_IN_LEDGERS: u32 = 17_280;
const INSTANCE_TTL_THRESHOLD: u32 = 30 * DAY_IN_LEDGERS;
const INSTANCE_TTL_EXTEND_TO: u32 = 90 * DAY_IN_LEDGERS;

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum AccountError {
    /// The current ledger is before `locked_until`.
    Locked = 1,
    /// The account's NFT is inside the account itself, directly or through a
    /// chain of accounts; nobody can authorize it.
    SelfOwned = 2,
    /// `execute` tried to send an NFT into its own account.
    SelfTransferBlocked = 3,
    /// A Path B auth entry carried delegates other than exactly `[owner]`.
    InvalidDelegates = 4,
    /// The requested lock is in the past, shorter than the current one, or too long.
    InvalidLock = 5,
    /// `execute` tried to send an NFT into an account whose NFT is, somewhere
    /// up the chain, inside the sent NFT's account: they would own each other.
    CycleBlocked = 6,
    /// The account was asked to grant an allowance (`approve` or
    /// `approve_for_all`), which would outlive a sale of the NFT.
    AllowanceBlocked = 7,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Nft,
    TokenId,
    State,
    LockedUntil,
}

/// Emitted after every successful `execute`.
#[contractevent(topics = ["executed"], data_format = "single-value")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Executed {
    #[topic]
    pub target: Address,
    #[topic]
    pub func: Symbol,
    pub state: u64,
}

/// Emitted after every successful `lock`.
#[contractevent(topics = ["locked"], data_format = "single-value")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LockSet {
    pub until_ledger: u32,
}

#[contract]
pub struct HeybeAccount;

#[contractimpl]
impl HeybeAccount {
    /// Binds the account to an NFT. Called by the registry at deployment.
    pub fn __constructor(env: Env, nft: Address, token_id: u32) {
        let storage = env.storage().instance();
        storage.set(&DataKey::Nft, &nft);
        storage.set(&DataKey::TokenId, &token_id);
        storage.set(&DataKey::State, &0u64);
        storage.set(&DataKey::LockedUntil, &0u32);
        extend_instance(&env);
    }

    /// The NFT this account is bound to.
    pub fn token(env: Env) -> (Address, u32) {
        (bound_nft(&env), bound_token_id(&env))
    }

    /// Current owner, read live from `nft.owner_of(token_id)`.
    pub fn owner(env: Env) -> Address {
        current_owner(&env)
    }

    /// Increments on every `execute`, successful `__check_auth` and `lock`.
    pub fn state(env: Env) -> u64 {
        env.storage().instance().get(&DataKey::State).unwrap_or(0)
    }

    /// Ledger sequence until which the account is locked (0 = never locked).
    pub fn locked_until(env: Env) -> u32 {
        read_locked_until(&env)
    }

    /// Path A. Calls `func(args)` on `target` as this account.
    ///
    /// Requires the current NFT owner's authorization. A target that calls
    /// `require_auth` on this account is satisfied automatically, because the
    /// account is its direct invoker.
    pub fn execute(
        env: Env,
        target: Address,
        func: Symbol,
        args: Vec<Val>,
    ) -> Result<Val, AccountError> {
        let owner = checked_owner(&env)?;
        ensure_unlocked(&env)?;
        owner.require_auth();

        guard_call(&env, &target, &func, &args)?;

        let state = bump_state(&env);
        extend_instance(&env);
        Executed {
            target: target.clone(),
            func: func.clone(),
            state,
        }
        .publish(&env);

        Ok(env.invoke_contract::<Val>(&target, &func, args))
    }

    /// Locks the account until `until_ledger`. While locked, `execute` and
    /// `__check_auth` fail. A lock can be extended but never shortened.
    pub fn lock(env: Env, until_ledger: u32) -> Result<(), AccountError> {
        let owner = checked_owner(&env)?;
        owner.require_auth();

        let now = env.ledger().sequence();
        let current = read_locked_until(&env);
        let max = now.saturating_add(MAX_LOCK_LEDGERS);
        if until_ledger <= now || until_ledger <= current || until_ledger > max {
            return Err(AccountError::InvalidLock);
        }

        env.storage()
            .instance()
            .set(&DataKey::LockedUntil, &until_ledger);
        bump_state(&env);
        extend_instance(&env);
        LockSet { until_ledger }.publish(&env);
        Ok(())
    }

    /// Extends the account's instance TTL. Anyone may call it.
    pub fn extend_ttl(env: Env) {
        extend_instance(&env);
    }
}

#[contractimpl]
impl CustomAccountInterface for HeybeAccount {
    /// The account verifies no signature itself; the owner signs as a delegate.
    type Signature = ();
    type Error = AccountError;

    /// Path B (CAP-71). Accepts exactly one delegated signer, the current NFT
    /// owner, and forwards the authorization to it. The calls being
    /// authorized go through the same guards as in `execute`.
    fn __check_auth(
        env: Env,
        _signature_payload: Hash<32>,
        _signatures: (),
        auth_contexts: Vec<Context>,
    ) -> Result<(), AccountError> {
        let owner = checked_owner(&env)?;
        ensure_unlocked(&env)?;

        for context in auth_contexts.iter() {
            if let Context::Contract(ContractContext { contract, fn_name, args }) = context {
                guard_call(&env, &contract, &fn_name, &args)?;
            }
        }

        let delegates = env.custom_account().get_delegated_signers();
        if delegates.len() != 1 || delegates.get_unchecked(0) != owner {
            return Err(AccountError::InvalidDelegates);
        }

        bump_state(&env);
        extend_instance(&env);
        env.custom_account().delegate_auth(&owner);
        Ok(())
    }
}

fn bound_nft(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Nft).unwrap()
}

fn bound_token_id(env: &Env) -> u32 {
    env.storage().instance().get(&DataKey::TokenId).unwrap()
}

fn read_locked_until(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::LockedUntil)
        .unwrap_or(0)
}

fn current_owner(env: &Env) -> Address {
    let token_id = bound_token_id(env);
    env.invoke_contract::<Address>(
        &bound_nft(env),
        &symbol_short!("owner_of"),
        vec![env, token_id.into_val(env)],
    )
}

/// The current owner, unless the account's NFT is inside the account itself,
/// directly or through a chain of accounts (which would otherwise recurse
/// until the budget runs out).
fn checked_owner(env: &Env) -> Result<Address, AccountError> {
    let owner = current_owner(env);
    let me = env.current_contract_address();
    let mut holder = owner.clone();
    for _ in 0..MAX_CHAIN_DEPTH {
        if holder == me {
            return Err(AccountError::SelfOwned);
        }
        match bound_token_of(env, &holder).and_then(|(nft, id)| try_owner_of(env, &nft, id)) {
            Some(next) => holder = next,
            None => break,
        }
    }
    Ok(owner)
}

/// The NFT an address is bound to, if it is a Heybe account (anything that
/// answers `token()` like one). Plain Stellar accounts and missing contracts
/// are not; a contract that fails or answers oddly is treated as not.
fn bound_token_of(env: &Env, address: &Address) -> Option<(Address, u32)> {
    if *address == env.current_contract_address() {
        // Calling ourselves would be re-entry, which the host refuses.
        return Some((bound_nft(env), bound_token_id(env)));
    }
    match address.executable() {
        None | Some(Executable::Account) => return None,
        _ => {}
    }
    match env.try_invoke_contract::<(Address, u32), Error>(address, &symbol_short!("token"), vec![env]) {
        Ok(Ok(bound)) => Some(bound),
        _ => None,
    }
}

fn try_owner_of(env: &Env, nft: &Address, token_id: u32) -> Option<Address> {
    match env.try_invoke_contract::<Address, Error>(
        nft,
        &symbol_short!("owner_of"),
        vec![env, token_id.into_val(env)],
    ) {
        Ok(Ok(owner)) => Some(owner),
        _ => None,
    }
}

/// Refuses the calls that would undo what the account promises: granting an
/// allowance, or closing an ownership cycle.
fn guard_call(env: &Env, target: &Address, func: &Symbol, args: &Vec<Val>) -> Result<(), AccountError> {
    if grants_allowance(env, func, args) {
        return Err(AccountError::AllowanceBlocked);
    }
    if let Some((to, token_id)) = nft_transfer(env, func, args) {
        guard_placement(env, target, token_id, &to)?;
    }
    Ok(())
}

/// Whether `func(args)` gives someone else the right to move what the account
/// holds. Covers the standard functions:
/// - SEP-41 `approve(from, spender, amount: i128, live_until)`
/// - SEP-50 `approve(approver, approved, token_id: u32, live_until)`
/// - SEP-50 `approve_for_all(owner, operator, live_until)`
///
/// Setting the amount (SEP-41) or `live_until` (SEP-50) to zero revokes, and
/// is allowed. A call by these names with any other shape counts as a grant.
fn grants_allowance(env: &Env, func: &Symbol, args: &Vec<Val>) -> bool {
    let u32_at = |i: u32| args.get(i).and_then(|v| u32::try_from_val(env, &v).ok());
    let i128_at = |i: u32| args.get(i).and_then(|v| i128::try_from_val(env, &v).ok());

    if *func == symbol_short!("approve") {
        let revokes = args.len() == 4
            && (i128_at(2) == Some(0) || (u32_at(2).is_some() && u32_at(3) == Some(0)));
        !revokes
    } else if *func == Symbol::new(env, "approve_for_all") {
        !(args.len() == 3 && u32_at(2) == Some(0))
    } else {
        false
    }
}

/// Refuses sending NFT `(nft, token_id)` to `to` when that would close an
/// ownership cycle: `to` is the NFT's own account, or `to` is an account
/// whose chain of owners leads back to the NFT's account.
fn guard_placement(env: &Env, nft: &Address, token_id: u32, to: &Address) -> Result<(), AccountError> {
    let mut holder = to.clone();
    for depth in 0..MAX_CHAIN_DEPTH {
        let Some((bound, bound_id)) = bound_token_of(env, &holder) else {
            return Ok(());
        };
        if bound == *nft && bound_id == token_id {
            return Err(if depth == 0 {
                AccountError::SelfTransferBlocked
            } else {
                AccountError::CycleBlocked
            });
        }
        match try_owner_of(env, &bound, bound_id) {
            Some(next) => holder = next,
            None => return Ok(()),
        }
    }
    Ok(())
}

fn ensure_unlocked(env: &Env) -> Result<(), AccountError> {
    if env.ledger().sequence() < read_locked_until(env) {
        return Err(AccountError::Locked);
    }
    Ok(())
}

fn bump_state(env: &Env) -> u64 {
    let storage = env.storage().instance();
    let next = storage.get::<_, u64>(&DataKey::State).unwrap_or(0) + 1;
    storage.set(&DataKey::State, &next);
    next
}

fn extend_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_TTL_THRESHOLD, INSTANCE_TTL_EXTEND_TO);
}

/// The recipient and token id when `func(args)` looks like a SEP-50 NFT
/// transfer (`transfer(from, to, id)` / `transfer_from(spender, from, to, id)`
/// with a `u32` id). Fungible transfers carry an `i128` amount and don't match.
fn nft_transfer(env: &Env, func: &Symbol, args: &Vec<Val>) -> Option<(Address, u32)> {
    let (to_index, id_index) = if *func == symbol_short!("transfer") {
        (1, 2)
    } else if *func == Symbol::new(env, "transfer_from") {
        (2, 3)
    } else {
        return None;
    };
    if args.len() != id_index + 1 {
        return None;
    }
    let to = Address::try_from_val(env, &args.get(to_index)?).ok()?;
    let id = u32::try_from_val(env, &args.get(id_index)?).ok()?;
    Some((to, id))
}

#[cfg(test)]
mod test;
