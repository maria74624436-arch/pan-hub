import type { Component } from 'vue'
import { Box, Document, Folder, Headset, Picture, Tickets, VideoPlay } from '@element-plus/icons-vue'

// 文件类型 → 图标/配色。百度与夸克页面共用，保证两端文件列表视觉一致。
export type FileCategory =
  | 'folder'
  | 'video'
  | 'image'
  | 'audio'
  | 'archive'
  | 'document'
  | 'code'
  | 'other'

export interface FileVisual {
  category: FileCategory
  icon: string
  color: string
  bg: string
  label: string
}

const VIDEO_EXTS = new Set(['mp4', 'mkv', 'avi', 'mov', 'wmv', 'flv', 'webm', 'm4v', 'ts', 'rmvb', 'mpeg', 'mpg'])
const IMAGE_EXTS = new Set(['jpg', 'jpeg', 'png', 'gif', 'webp', 'bmp', 'svg', 'ico', 'heic', 'avif', 'tiff', 'raw'])
const AUDIO_EXTS = new Set(['mp3', 'flac', 'wav', 'aac', 'ogg', 'm4a', 'wma', 'ape', 'opus'])
const ARCHIVE_EXTS = new Set(['zip', 'rar', '7z', 'tar', 'gz', 'bz2', 'xz', 'tgz', 'iso', 'dmg'])
const DOC_EXTS = new Set(['pdf', 'doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'txt', 'md', 'csv', 'rtf', 'epub', 'mobi', 'pages', 'numbers', 'key'])
const CODE_EXTS = new Set(['js', 'ts', 'jsx', 'tsx', 'vue', 'py', 'rs', 'go', 'java', 'c', 'cpp', 'h', 'hpp', 'cs', 'php', 'rb', 'sh', 'json', 'yaml', 'yml', 'toml', 'xml', 'html', 'css', 'scss', 'sql'])

export function getExtension(filename: string): string {
  const idx = filename.lastIndexOf('.')
  if (idx <= 0 || idx === filename.length - 1) return ''
  return filename.slice(idx + 1).toLowerCase()
}

export function getFileCategory(filename: string, isDir: boolean): FileCategory {
  if (isDir) return 'folder'
  const ext = getExtension(filename)
  if (VIDEO_EXTS.has(ext)) return 'video'
  if (IMAGE_EXTS.has(ext)) return 'image'
  if (AUDIO_EXTS.has(ext)) return 'audio'
  if (ARCHIVE_EXTS.has(ext)) return 'archive'
  if (DOC_EXTS.has(ext)) return 'document'
  if (CODE_EXTS.has(ext)) return 'code'
  return 'other'
}

export function getFileVisual(filename: string, isDir: boolean): FileVisual {
  const category = getFileCategory(filename, isDir)
  switch (category) {
    case 'folder':
      return { category, icon: 'Folder', color: '#d97706', bg: '#fef3c7', label: '文件夹' }
    case 'video':
      return { category, icon: 'VideoPlay', color: '#e11d48', bg: '#ffe4e6', label: '视频' }
    case 'image':
      return { category, icon: 'Picture', color: '#7c3aed', bg: '#f3e8ff', label: '图片' }
    case 'audio':
      return { category, icon: 'Headset', color: '#0891b2', bg: '#cffafe', label: '音频' }
    case 'archive':
      return { category, icon: 'Box', color: '#b45309', bg: '#ffedd5', label: '压缩包' }
    case 'document':
      return { category, icon: 'Document', color: '#2563eb', bg: '#dbeafe', label: '文档' }
    case 'code':
      return { category, icon: 'Tickets', color: '#059669', bg: '#d1fae5', label: '代码' }
    default:
      return { category, icon: 'Document', color: '#64748b', bg: '#f1f5f9', label: '文件' }
  }
}

export function formatStoragePercent(used?: number | null, total?: number | null): number {
  if (used == null || total == null || total <= 0) return 0
  return Math.min(100, Math.max(0, Math.round((used / total) * 1000) / 10))
}

const ICON_COMPONENTS: Record<string, Component> = {
  Folder,
  VideoPlay,
  Picture,
  Headset,
  Box,
  Document,
  Tickets,
}

/** 文件类型对应的图标组件 */
export function getFileIcon(visual: FileVisual): Component {
  return ICON_COMPONENTS[visual.icon] || Document
}

/** 文件图标徽章：图标组件 + 底色/前景色样式，供 .file-icon-badge 使用 */
export function getFileBadge(filename: string, isDir: boolean): { icon: Component; style: Record<string, string> } {
  const visual = getFileVisual(filename, isDir)
  return {
    icon: getFileIcon(visual),
    style: { backgroundColor: visual.bg, color: visual.color },
  }
}
