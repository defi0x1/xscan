/** `active` is false once this payment has run out, even while others still boost the token. */
export interface Paid { token: string; boosts: number; active: boolean }
/** What became of one payment. `paid` is what the server read in that transaction, `shown` the boosts the token shows now.
 *  The total alone cannot tell: others can boost the same token, and older boosts can end, at the same time. */
export function outcome(paid: Paid[] | null, token: string, shown: number | null): { at: "live" | "hidden"; boosts: number } | null {
  const mine = paid?.filter((x) => x.token === token) ?? [];
  if (!mine.length || shown == null) return null;
  const active = mine.filter((x) => x.active);
  const live = active.length > 0 && shown > 0;
  const boosts = (live ? active : mine).reduce((n, x) => n + x.boosts, 0);
  return { at: live ? "live" : "hidden", boosts };
}
