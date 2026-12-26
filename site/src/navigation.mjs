import { languagePages } from './language-pages.mjs';
import { manualPages } from './manual-pages.mjs';
import { hostPages } from './host-pages.mjs';

const groupTranslations = Object.freeze({
  Start: '快速开始',
  Language: '语言基础',
  'Standard library': '标准库',
  Embedding: 'Rust 嵌入',
  Reference: '工具与参考',
});

// Inventory of shipped canonical pages. Add a route here in the same change as its content.
export const pages = Object.freeze([
  Object.freeze({
    path: '',
    group: 'Start',
    title: 'Kagari',
    description: 'A statically typed, GC-backed scripting language for Rust-hosted applications.',
    zh: Object.freeze({
      title: 'Kagari',
      description: '为 Rust 宿主应用设计的静态类型、GC 托管脚本语言。',
    }),
  }),
  Object.freeze({
    path: 'start/quickstart',
    group: 'Start',
    title: 'Quickstart',
    description: 'Create a Kagari project, run your first program and tour the core syntax in five minutes.',
    zh: Object.freeze({
      title: '快速开始',
      description: '五分钟创建第一个 Kagari 项目、运行程序并体验核心语法。',
    }),
  }),
  Object.freeze({
    path: 'start/coming-from',
    group: 'Start',
    title: 'Coming from Rust or TypeScript',
    description: 'Map your existing Rust or TypeScript mental model onto Kagari in five minutes.',
    zh: Object.freeze({
      title: '从 Rust 或 TypeScript 快速上手',
      description: '五分钟将 Rust 或 TypeScript 经验映射到 Kagari 的核心模型。',
    }),
  }),
  ...manualPages.filter(({ group }) => group === 'Start'),
  Object.freeze({
    path: 'playground',
    group: 'Start',
    title: 'Playground',
    description: 'Compile and run Kagari locally in your browser with zero setup.',
    zh: Object.freeze({
      title: '在线试玩 Playground',
      description: '无需安装任何工具，在浏览器本地编译并运行 Kagari 代码。',
    }),
  }),
  ...languagePages,
  ...manualPages.filter(({ group }) => group === 'Standard library'),
  ...hostPages,
  ...manualPages.filter(({ group }) => group === 'Reference'),
]);

/** Every HTML route emitted across enabled Starlight locales (root English + zh fallback/translations). */
export const renderedRoutes = Object.freeze([
  ...pages.map(({ path, title, description }) => Object.freeze({ path, title, description })),
  ...pages.map(({ path, title, description, zh }) => Object.freeze({
    path: path ? `zh/${path}` : 'zh',
    title: zh?.title ?? title,
    description: zh?.description ?? description,
  })),
]);

export const sidebar = [...new Set(pages.map(({ group }) => group))].map((label) => ({
  label,
  translations: groupTranslations[label] ? { 'zh-CN': groupTranslations[label] } : undefined,
  items: pages.filter((entry) => entry.group === label).map(({ title, path, zh }) => ({
    label: title,
    translations: zh ? { 'zh-CN': zh.title } : undefined,
    // Starlight prefixes locale and Astro base automatically; MDX content uses page()/zhPage().
    link: `/${path ? `${path}/` : ''}`,
  })),
}));
