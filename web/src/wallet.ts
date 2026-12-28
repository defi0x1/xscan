import { MOCK } from "./api";

/* Talks to the wallet in the browser, and only when the user clicks. It asks for one plain payment:
   never a signature, never an approval, never a key. */
export interface Provider { request(args: { method: string; params?: unknown[] }): Promise<unknown> }
export interface Wallet { id: string; name: string; icon?: string; provider: Provider }
export type Problem = "rejected" | "funds" | "chain" | "waiting" | "failed" | "other";
export class WalletError extends Error { constructor(readonly problem: Problem, message = "") { super(message); } }

/** `cast sig "boost(address)"` */
const BOOST_SELECTOR = "0xb7c6ad2f";
const X_LAYER = { chainId: "0xc4", chainName: "X Layer", rpcUrls: ["https://rpc.xlayer.tech"], blockExplorerUrls: ["https://web3.okx.com/explorer/xlayer"], nativeCurrency: { name: "OKB", symbol: "OKB", decimals: 18 } };
export const isAddress = (a: unknown): a is string => typeof a === "string" && /^0x[0-9a-f]{40}$/i.test(a);

/** Lists the wallets in this browser (EIP-6963). A lone window.ethereum is used when none announces itself. */
export function findWallets(onChange: (list: Wallet[]) => void): () => void {
  let on = true;
  // Sample mode must never reach a real wallet.
  if (MOCK) { import("./mock").then((m) => on && onChange(m.mockWallets)); return () => { on = false; }; }
  const found = new Map<string, Wallet>();
  const announce = (e: Event) => {
    const { info, provider } = (e as CustomEvent).detail ?? {};
    if (typeof info?.uuid !== "string" || typeof info.name !== "string" || typeof provider?.request !== "function") return;
    const icon = typeof info.icon === "string" && /^data:image\//i.test(info.icon) ? info.icon : undefined;
    found.set(info.uuid, { id: info.uuid, name: info.name.slice(0, 40), icon, provider });
    onChange([...found.values()]);
  };
  addEventListener("eip6963:announceProvider", announce);
  dispatchEvent(new Event("eip6963:requestProvider"));
  const timer = setTimeout(() => {
    const provider = (window as { ethereum?: Provider }).ethereum;
    onChange(!found.size && typeof provider?.request === "function" ? [{ id: "window", name: "", provider }] : [...found.values()]);
  }, 300);
  return () => { removeEventListener("eip6963:announceProvider", announce); clearTimeout(timer); };
}

/** Wallets nest the real error in different places. */
function reason(e: unknown): WalletError {
  if (e instanceof WalletError) return e;
  const x = e as { code?: number; message?: string; data?: { originalError?: { code?: number; message?: string } } } | null;
  const code = x?.data?.originalError?.code ?? x?.code, message = String(x?.data?.originalError?.message ?? x?.message ?? "").slice(0, 160);
  if (code === 4001 || x?.code === 4001 || code === 4100) return new WalletError("rejected");
  if (code === -32002) return new WalletError("waiting");
  if (/insufficient funds|exceeds balance|not enough/i.test(message)) return new WalletError("funds");
  if (/revert/i.test(message)) return new WalletError("failed");
  return new WalletError("other", message);
}
const ask = (p: Provider, method: string, params?: unknown[]) => p.request(params ? { method, params } : { method }).catch((e) => { throw reason(e); });

const accountOf = (list: unknown) => (Array.isArray(list) && isAddress(list[0]) ? list[0].toLowerCase() : null);
/** Opens the wallet's own connect window. */
export async function connect(p: Provider): Promise<string> {
  const account = accountOf(await ask(p, "eth_requestAccounts"));
  if (!account) throw new WalletError("rejected");
  return account;
}
export const currentAccount = async (p: Provider) => accountOf(await ask(p, "eth_accounts"));
export async function onChain(p: Provider, chain: number): Promise<boolean> {
  try { return BigInt((await ask(p, "eth_chainId")) as string) === BigInt(chain); } catch { return false; }
}
/** Moves the wallet to the right chain and makes sure that it is really there. */
export async function moveToChain(p: Provider, chain: number): Promise<void> {
  if (await onChain(p, chain)) return;
  const chainId = "0x" + chain.toString(16);
  try {
    await p.request({ method: "wallet_switchEthereumChain", params: [{ chainId }] });
  } catch (e) {
    const err = e as { code?: number; data?: { originalError?: { code?: number } } } | null;
    if (chainId !== X_LAYER.chainId || (err?.code !== 4902 && err?.data?.originalError?.code !== 4902)) throw reason(e).problem === "rejected" ? new WalletError("rejected") : new WalletError("chain");
    await ask(p, "wallet_addEthereumChain", [X_LAYER]);
  }
  if (!(await onChain(p, chain))) throw new WalletError("chain");
}
export const balanceOf = async (p: Provider, account: string) => BigInt((await ask(p, "eth_getBalance", [account, "latest"])) as string);

export interface Payment { account: string; contract: string; token: string; wei: bigint; chain: number }
export async function sendBoost(p: Provider, { account, contract, token, wei, chain }: Payment): Promise<string> {
  const data = BOOST_SELECTOR + token.slice(2).toLowerCase().padStart(64, "0");
  const hash = await ask(p, "eth_sendTransaction", [{ from: account, to: contract, value: "0x" + wei.toString(16), data, chainId: "0x" + chain.toString(16) }]);
  if (typeof hash !== "string" || !/^0x[0-9a-f]{64}$/i.test(hash)) throw new WalletError("other");
  return hash;
}
/** null while the transaction waits, or when the wallet cannot tell. */
export async function succeeded(p: Provider, hash: string): Promise<boolean | null> {
  try { const r = (await ask(p, "eth_getTransactionReceipt", [hash])) as { status?: string } | null; return r?.status ? BigInt(r.status) === 1n : null; } catch { return null; }
}

/** Price of `usd` in wei, rounded up to six decimals of OKB so that the amount on the page is exactly the amount that is sent. */
export function okbFor(usd: number, okbUsd: number): bigint {
  const cents = BigInt(Math.round(usd * 1e8)), price = BigInt(Math.floor(okbUsd * 1e8)), step = 10n ** 12n;
  const wei = (cents * 10n ** 18n + price - 1n) / price;
  return ((wei + step - 1n) / step) * step;
}
export function okbText(wei: bigint): string {
  const [whole, part] = [wei / 10n ** 18n, (wei % 10n ** 18n) / 10n ** 12n];
  return whole + "." + (String(part).padStart(6, "0").replace(/0+$/, "") || "0");
}
