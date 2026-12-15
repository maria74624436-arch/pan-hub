import { createApp } from 'vue'
import { createPinia } from 'pinia'
import ElementPlus from 'element-plus'
import 'element-plus/dist/index.css'
import * as ElementPlusIconsVue from '@element-plus/icons-vue'

import App from './App.vue'
import router from './router'
import './styles/main.scss'
import './styles/mobile.scss'
// 夸克页面主题（规则只作用于 .quark-app / .quark-overlay）
import './quark/styles/quark-theme.scss'
import { quarkClient, quarkSilentClient } from './quark/http'
import { installAccountContextInterceptor } from './quark/context'

// 夸克请求带当前夸克账号头；只装在夸克的两个客户端上，百度请求不受影响
installAccountContextInterceptor(quarkClient)
installAccountContextInterceptor(quarkSilentClient)

const app = createApp(App)
const pinia = createPinia()

// 注册所有 Element Plus 图标
for (const [key, component] of Object.entries(ElementPlusIconsVue)) {
  app.component(key, component)
}

app.use(pinia)
app.use(router)
app.use(ElementPlus)

// 初始化 Web 认证 Store（在 pinia 安装后）
import { useWebAuthStore } from './stores/webAuth'
const webAuthStore = useWebAuthStore()
webAuthStore.initialize()

app.mount('#app')

