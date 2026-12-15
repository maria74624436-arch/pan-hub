/**
 * 剪贴板复制工具
 *
 * 背景：`navigator.clipboard` 属于 Secure Context API，仅在 HTTPS / localhost /
 * 127.0.0.1 下存在。本项目通过 Docker 暴露 HTTP 端口（见 docker-compose.yml），
 * 用户以 http://<服务器IP>:7917 访问时 `navigator.clipboard` 为 undefined，
 * 直接 `navigator.clipboard.writeText()` 会抛 TypeError，导致复制全部失败。
 *
 * 这里统一封装 copyText()：优先走异步 Clipboard API，不可用（非安全上下文）
 * 或调用失败（文档未聚焦、权限被拒）时，降级到 `document.execCommand('copy')`。
 * 降级路径在 HTTP 下同样有效，但要求处于用户手势的激活窗口内——因此调用方
 * 必须在点击事件的处理函数里调用，不要在无关的异步流程中间调用。
 */

/**
 * 把文本写入剪贴板。
 * @returns 是否复制成功，调用方据此决定提示成功还是"请手动复制"
 */
export async function copyText(text: string): Promise<boolean> {
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text)
      return true
    } catch {
      // 落到下面的降级路径
    }
  }
  return fallbackCopy(text)
}

/** execCommand 降级实现：借助一个临时 textarea 选中并复制 */
function fallbackCopy(text: string): boolean {
  const textarea = document.createElement('textarea')
  textarea.value = text
  // 必须保持可渲染（display:none / visibility:hidden 无法被选中），
  // 用 fixed + opacity 0 隐藏，避免插入时页面滚动跳动
  textarea.style.position = 'fixed'
  textarea.style.top = '0'
  textarea.style.left = '0'
  textarea.style.opacity = '0'
  textarea.style.pointerEvents = 'none'
  // 只读可防止移动端弹出软键盘，同时不影响 select()
  textarea.setAttribute('readonly', '')
  document.body.appendChild(textarea)
  try {
    textarea.select()
    // iOS Safari 下 select() 对 readonly 元素不生效，需显式指定选区
    textarea.setSelectionRange(0, text.length)
    return document.execCommand('copy')
  } catch {
    return false
  } finally {
    document.body.removeChild(textarea)
  }
}
