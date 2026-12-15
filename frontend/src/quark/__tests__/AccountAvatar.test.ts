import { mount } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
vi.mock('@/quark/http', () => ({ quarkClient: {}, quarkSilentClient: {}, getWebAuthAccessToken: () => null, QUARK_API_BASE: '/api/v1/quark' }))
import AccountAvatar from '../AccountAvatar.vue'
import type { AccountProfile, Membership } from '../account'
const make = (type: Membership['member_type']): AccountProfile => ({ fingerprint: 'a'.repeat(64), nickname: 'Alice', verified_at: 1,
  avatar_url: 'https://image.quark.cn/avatar.png', membership: { member_type: type, expires_at: null, total_bytes: null, used_bytes: null } })
let wrapper: ReturnType<typeof mount> | undefined
afterEach(() => { wrapper?.unmount(); wrapper = undefined })
describe('current account avatar', () => {
  it('renders saved-account avatars without adding a misleading navigation button', async () => {
    wrapper = mount(AccountAvatar, { props: { profile: make('VIP'), state: 'logged_in', interactive: false } })
    expect(wrapper.element.tagName).toBe('SPAN'); expect(wrapper.find('img').exists()).toBe(true)
    await wrapper.trigger('click'); expect(wrapper.emitted('click')).toBeUndefined()
    expect(wrapper.attributes('aria-label')).not.toContain('打开账号管理')
  })
  it('uses the account photo and renders the member-level ring', async () => {
    wrapper = mount(AccountAvatar, { props: { profile: make('NORMAL'), state: 'logged_in' } })
    expect(wrapper.classes()).toContain('ring-normal')
    expect(wrapper.find('img').attributes('src')).toBe('https://image.quark.cn/avatar.png')
    expect(wrapper.find('img').attributes('referrerpolicy')).toBe('no-referrer')
    for (const [type, ring] of [['VIP', 'vip'], ['EXP_VIP', 'vip'], ['SUPER_VIP', 'super'], ['EXP_SVIP', 'super'], ['Z_VIP', 'plus']] as const) {
      await wrapper.setProps({ profile: make(type) }); expect(wrapper.classes()).toContain('ring-' + ring)
    }
    expect(wrapper.attributes('title')).toContain('Alice')
    await wrapper.trigger('click'); expect(wrapper.emitted('click')).toHaveLength(1)
  })
  it('uses a neutral ring for expired or logged-out accounts', async () => {
    const p = make('SUPER_VIP'); p.membership!.expires_at = 1
    wrapper = mount(AccountAvatar, { props: { profile: p, state: 'logged_in' } })
    expect(wrapper.classes()).toContain('ring-normal'); expect(wrapper.attributes('title')).toContain('已到期')
    await wrapper.setProps({ profile: make('SUPER_VIP'), state: 'expired' })
    expect(wrapper.classes()).toContain('ring-normal'); expect(wrapper.attributes('title')).toContain('登录已失效')
  })
  it('falls back when the image fails and loads the next account photo after switching', async () => {
    wrapper = mount(AccountAvatar, { props: { profile: make('VIP'), state: 'logged_in' } })
    await wrapper.find('img').trigger('error'); expect(wrapper.find('img').exists()).toBe(false)
    await wrapper.setProps({ profile: { ...make('SUPER_VIP'), avatar_url: 'https://image.quark.cn/next.png' } })
    expect(wrapper.find('img').attributes('src')).toContain('next.png')
    await wrapper.setProps({ profile: null, state: 'logged_out' }); expect(wrapper.find('img').exists()).toBe(false)
    expect(wrapper.attributes('aria-label')).toContain('打开账号管理')
  })
})
