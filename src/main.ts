import { createApp } from "vue";
import App from "./App.vue";
import "./style.css";

// 单窗口架构：初始化态由 App 内部覆盖层承担（不再是独立 splash 窗口），
// 入口永远直接挂载 App，由它自己跑自检再切主界面。
createApp(App).mount("#app");
