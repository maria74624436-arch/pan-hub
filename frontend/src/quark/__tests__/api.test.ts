import { describe, it, expect, vi } from 'vitest'
const post = vi.hoisted(() => vi.fn().mockResolvedValue('task-id'))
vi.mock('@/quark/http', () => ({ quarkClient: { post }, quarkSilentClient: { post }, getWebAuthAccessToken: () => null, QUARK_API_BASE: '/api/v1/quark' }))
import { createDownload } from '../api'
describe('opaque file selection', () => {
  it('submits a 32-digit fid unchanged without a URL or local session path', async () => {
    const fid = '12345678901234567890123456789012'
    await createDownload(fid)
    expect(post).toHaveBeenCalledWith('/downloads', { remote_id: fid })
  })
})

it('submits an exact share reference without credentials or an invented fid', async () => {
  const { createShareDownload } = await import('../api')
  await createShareDownload({ url: 'https://pan.quark.cn/s/abc123', path: '目录/文件.mp4' })
  expect(post).toHaveBeenLastCalledWith('/downloads/share', { url: 'https://pan.quark.cn/s/abc123', path: '目录/文件.mp4' })
})

it('downloads the entire directory with one request and no client file list', async () => {
  const { downloadDirectory, resumeGroup } = await import('../api')
  const source = { kind: 'personal' as const, parent_id: '0', remote_id: '12345678901234567890123456789012' }
  await downloadDirectory(source)
  expect(post).toHaveBeenLastCalledWith('/download-groups/directory', source, { timeout: 130000 })
  await resumeGroup('group-id')
  expect(post).toHaveBeenLastCalledWith('/download-groups/group-id/resume', { retry_failed: false })
})
