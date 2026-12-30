export const REGION_ORDER_CODES = [
  'HK',
  'TW',
  'JP',
  'SG',
  'US',
  'KR',
  'GB',
  'DE',
  'FR',
  'NL',
  'TH',
] as const

export type RegionCode = (typeof REGION_ORDER_CODES)[number]

const REGION_NAMES: Record<RegionCode, string> = {
  HK: '香港',
  TW: '台湾',
  JP: '日本',
  SG: '新加坡',
  US: '美国',
  KR: '韩国',
  GB: '英国',
  DE: '德国',
  FR: '法国',
  NL: '荷兰',
  TH: '泰国',
}

const FLAG_RE = /[\u{1F1E6}-\u{1F1FF}]{2}/u
const CODE_RE = /(?<![A-Za-z])(HK|TW|JP|SG|US|KR|GB|DE|FR|NL|TH)(?![A-Za-z])/i

export const isRegionCode = (value: string): value is RegionCode =>
  (REGION_ORDER_CODES as readonly string[]).includes(value)

const substringAfter = (value: string, separator: string) => {
  const index = value.indexOf(separator)
  return index < 0 ? '' : value.slice(index + separator.length)
}

const substringBefore = (value: string, separator: string) => {
  const index = value.indexOf(separator)
  return index < 0 ? value : value.slice(0, index)
}

/** Same order as the region labels used by the subscription: `·日本|` first, then flag or code. */
export function regionCodeFromName(name: string): RegionCode | null {
  const tag = substringBefore(substringAfter(name, '·'), '|').trim()
  const byTag = REGION_ORDER_CODES.find((code) => REGION_NAMES[code] === tag)
  if (byTag) return byTag

  const byName = REGION_ORDER_CODES.find((code) => name.includes(REGION_NAMES[code]))
  if (byName) return byName

  const flag = FLAG_RE.exec(name)
  if (flag) {
    const first = String.fromCharCode(
      'A'.charCodeAt(0) + ((flag[0].codePointAt(0) ?? 0) - 0x1f1e6),
    )
    const second = String.fromCharCode(
      'A'.charCodeAt(0) + ((flag[0].codePointAt(2) ?? 0) - 0x1f1e6),
    )
    const code = `${first}${second}`
    if (isRegionCode(code)) return code
  }

  const matched = CODE_RE.exec(name)
  if (matched) {
    const code = matched[1].toUpperCase()
    if (isRegionCode(code)) return code
  }

  return null
}

/**
 * Sort key: region position first, then delay. Mirrors the Android region order, where
 * 65536 leaves room for any delay and untested or failed entries go last in their region.
 */
export function regionSortKey(
  order: readonly string[],
  name: string,
  delay?: number | null,
): number {
  const code = regionCodeFromName(name)
  const position = code && order.includes(code) ? order.indexOf(code) : order.length
  const value = delay != null && delay > 0 && delay < 65535 ? delay : 65535
  return position * 65536 + value
}
