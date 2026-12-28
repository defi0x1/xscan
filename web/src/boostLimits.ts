/** Both restrictions can apply to the same pack. */
export function boostLimits(wallets: number | null | undefined, secondsLeft: number, hours: number) {
  return {
    few: wallets != null && wallets < 5 ? wallets : null,
    soon: secondsLeft < hours * 3600 ? secondsLeft : null,
  };
}
