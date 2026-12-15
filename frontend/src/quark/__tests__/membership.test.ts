import { describe, expect, it, vi } from 'vitest'
vi.mock('@/quark/http', () => ({ quarkClient: {}, quarkSilentClient: {}, getWebAuthAccessToken: () => null, QUARK_API_BASE: '/api/v1/quark' }))
import { membershipLabel, membershipTag, type AccountProfile, type Membership } from '../account'
const profile = (type: Membership['member_type'], expiry: number | null = null): AccountProfile => ({ fingerprint: 'a'.repeat(64), nickname: 'test', verified_at: 1, membership: { member_type: type, expires_at: expiry, total_bytes: 6601096298496, used_bytes: 0 } })
describe('official membership presentation', () => {
  it('uses server type, including trial and plus tiers, rather than cloud capacity', () => {
    expect(membershipLabel(profile('NORMAL'))).toBe('普通用户')
    expect(membershipTag(profile('NORMAL'))).toBe('info')
    expect(membershipLabel(profile('VIP'))).toBe('VIP')
    expect(membershipLabel(profile('MINI_VIP'))).toBe('MINI VIP')
    expect(membershipLabel(profile('SUPER_VIP'))).toBe('超级 VIP')
    expect(membershipLabel(profile('EXP_VIP'))).toBe('体验 VIP')
    expect(membershipLabel(profile('EXP_SVIP'))).toBe('体验超级 VIP')
    expect(membershipLabel(profile('Z_VIP'))).toBe('超级 VIP+')
  })
  it('keeps missing metadata unknown and marks a cached membership after its expiry', () => {
    expect(membershipLabel(null)).toBe('会员待验证')
    expect(membershipLabel(profile('UNKNOWN'))).toBe('会员状态未知')
    expect(membershipLabel(profile('SUPER_VIP', 1700000000), 1700000000001)).toContain('已到期')
    expect(membershipTag(profile('SUPER_VIP', 1700000000), 1700000000001)).toBe('info')
  })
})
