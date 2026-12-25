/** The units a file size is shown in, each 1024 of the one before: keys of `mobile.files`. */
const UNITS = ["bytes", "kb", "mb", "gb"] as const;
const UNIT_STEP = 1024;
/** Below this many of a unit, one decimal is shown. */
const DECIMALS_BELOW = 10;

/** `bytes` in the largest unit it fills. */
export function fileSize(bytes: number): { n: number; unit: (typeof UNITS)[number]; decimals: number } {
  let n = bytes;
  let step = 0;
  while (n >= UNIT_STEP && step < UNITS.length - 1) {
    n /= UNIT_STEP;
    step++;
  }
  return { n, unit: UNITS[step], decimals: step > 0 && n < DECIMALS_BELOW ? 1 : 0 };
}
