// Sale flow on Stellar testnet: an AI agent is sold together with its money.
//
// Shows what the reference market checks. The seller empties the agent's
// account after the buyer has signed, and the network refuses the sale. Then
// an honest sale goes through, and the seller is locked out.
//
//   cd scripts && npm run flow:sale

import { nativeToScVal, xdr } from "@stellar/stellar-sdk";
import {
  Evidence,
  addr,
  contractLink,
  deployments as d,
  expectFailedOnChain,
  expectRejected,
  i128,
  identity,
  invoke,
  read,
  server,
  signOnly,
  str,
  submitExpectingFailure,
  sym,
  u32,
  vec,
  xlm,
} from "../lib/heybe.ts";

const ali = identity("heybe-ali");
const ayse = identity("heybe-ayse");
const bob = identity("heybe-bob");
const agents = d.stellar8004IdentityRegistry;
const ev = new Evidence("sale");
const PRICE = 25;

const transfer = (from: string, to: string, stroops: bigint) =>
  [addr(d.xlmSac), sym("transfer"), vec([addr(from), addr(to), i128(stroops)])];

/** A contracttype struct is a map with symbol keys in alphabetical order. */
const struct = (fields: Record<string, xdr.ScVal>) =>
  xdr.ScVal.scvMap(Object.keys(fields).sort().map((k) => new xdr.ScMapEntry({ key: sym(k), val: fields[k] })));

console.log("Heybe sale flow — Stellar testnet\n");

// 1. An agent with 10 XLM in its own account
const reg = await invoke(ali, agents, "register_with_uri", [
  addr(ali.publicKey()),
  str("https://github.com/heybeonstellar/heybe#test-agent"),
]);
const agentId = Number(reg.value);
ev.tx("register_agent", `Ali registers a test agent on stellar-8004 and receives agent NFT #${agentId}`, reg);
const created = await invoke(ali, d.registry, "create_account", [addr(agents), u32(agentId)]);
const account = String(created.value);
ev.tx("create_account", "Ali creates the agent's Heybe account", created);
Object.assign(ev.context, { agentId, account, accountExplorer: contractLink(account), market: d.market });
ev.tx(
  "fund_account",
  "Ali puts 10 XLM in it",
  await invoke(ali, d.xlmSac, "transfer", [addr(ali.publicKey()), addr(account), i128(xlm(10))]),
);

const inside = async () => BigInt((await read(d.xlmSac, "balance", [addr(account)], ayse)) as bigint);
const nftArgs = [addr(agents), u32(agentId)];

// 2. List it. One transaction: the market's approval is part of it.
const until = (await server.getLatestLedger()).sequence + 17_280;
const list = await invoke(ali, d.market, "list", [
  addr(ali.publicKey()),
  ...nftArgs,
  i128(xlm(PRICE)),
  u32(until),
]);
ev.tx("list", `Ali lists the agent for ${PRICE} XLM. The NFT stays with him; the market only gets an approval`, list);
ev.note("no_escrow", "The agent NFT still belongs to Ali", String(await read(agents, "owner_of", [u32(agentId)], ayse)));

// 3. A listed agent keeps working
ev.tx(
  "works_while_listed",
  "While listed, the agent's account pays 1 XLM to Bob",
  await invoke(ali, account, "execute", transfer(account, bob.publicKey(), xlm(1))),
);

/** What Ayşe sees now, as the terms she signs. */
async function look() {
  const state = BigInt((await read(account, "state", [], ayse)) as bigint);
  const amount = await inside();
  const terms = struct({
    price: i128(xlm(PRICE)),
    state: nativeToScVal(state, { type: "u64" }),
    holdings: vec([struct({ token: addr(d.xlmSac), amount: i128(amount) })]),
  });
  return { state, amount, args: [addr(ayse.publicKey()), ...nftArgs, terms] };
}

// 4. The attack: Ayşe signs, Ali gets a transaction in first and takes the money out
const seen = await look();
ev.note("buyer_looks", "Ayşe sees what she would get, and signs exactly that", `state ${seen.state}, ${Number(seen.amount) / 1e7} XLM inside`);
const signed = await signOnly(ayse, d.market, "buy", seen.args);
ev.tx(
  "seller_empties_account",
  "Before her transaction lands, Ali moves all 9 XLM out of the account",
  await invoke(ali, account, "execute", transfer(account, ali.publicKey(), seen.amount)),
);
const failed = await submitExpectingFailure(signed);
const reason = await expectRejected(ayse, d.market, "buy", seen.args);
ev.tx(
  "sale_refused",
  "Ayşe's purchase fails on chain: the account isn't what she signed for (StateChanged = #7). She pays only the network fee",
  failed,
  reason,
);
ev.note("agent_unsold", "The agent still belongs to Ali", String(await read(agents, "owner_of", [u32(agentId)], ayse)));

// 5. The other attack: leave an allowance behind to use after the sale
const allowance = await expectRejected(ali, account, "execute", [
  addr(d.xlmSac),
  sym("approve"),
  vec([addr(account), addr(ali.publicKey()), i128(xlm(9)), u32(until)]),
]);
ev.note(
  "allowance_refused",
  "Ali tries to approve himself for the account's XLM, to collect it after the sale. The account refuses (AllowanceBlocked = #7)",
  allowance,
);

// 6. The honest sale
ev.tx(
  "refund_account",
  "Ali puts the 9 XLM back",
  await invoke(ali, d.xlmSac, "transfer", [addr(ali.publicKey()), addr(account), i128(xlm(9))]),
);
const again = await look();
const bought = await invoke(ayse, d.market, "buy", again.args);
ev.tx(
  "buy",
  `Ayşe looks again (state ${again.state}, ${Number(again.amount) / 1e7} XLM) and buys: ${PRICE} XLM to Ali and the agent to her, in one transaction`,
  bought,
);
ev.note("owner_after_sale", "The agent's account now answers to Ayşe", String(await read(account, "owner", [], ayse)));
ev.note("funds_after_sale", "The money inside came with it", `${Number(await inside()) / 1e7} XLM`);

// 7. After the sale
const old = await expectFailedOnChain(ali, account, "execute", transfer(account, ali.publicKey(), xlm(1)));
ev.tx("seller_rejected", "Ali tries to pay himself from the account. The transaction fails on chain", old, `failed as expected; required signer: ${old.requiredSigner}`);
ev.tx(
  "buyer_spends",
  "Ayşe pays 2 XLM from the account she bought",
  await invoke(ayse, account, "execute", transfer(account, bob.publicKey(), xlm(2))),
);
ev.tx(
  "buyer_binds_wallet",
  "Ayşe makes the account the agent's wallet on stellar-8004",
  await invoke(ayse, account, "execute", [
    addr(agents),
    sym("set_agent_wallet"),
    vec([addr(ayse.publicKey()), u32(agentId), addr(account)]),
  ]),
);

ev.save();
