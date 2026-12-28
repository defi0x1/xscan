/** What became of one payment. `paid` is what the server read in that transaction, `active` the boosts the token shows now.
 *  The total alone cannot tell: others can boost the same token, and older boosts can end, at the same time. */
export function outcome(paid: { token: string; boosts: number }[] | null, token: string, active: number | null): { at: "live" | "hidden"; boosts: number } | null {
  const mine = paid?.filter((x) => x.token === token) ?? [];
  if (!mine.length || active == null) return null;
  const boosts = mine.reduce((n, x) => n + x.boosts, 0);
  return { at: boosts > 0 && active > 0 ? "live" : "hidden", boosts };
}
