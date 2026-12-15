import { defineConfig } from 'vitest/config'
import vue from '@vitejs/plugin-vue'
import { fileURLToPath } from 'node:url'

export default defineConfig({
  plugins: [vue()],
  // 部分测试用 ?raw 读取后端源码 / 测试数据做前后端一致性校验，需放行仓库根目录
  server: {
    fs: {
      allow: ['..'],
    },
  },
  test: {
    environment: 'happy-dom',
    globals: true,
  },
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url))
    }
  }
})
