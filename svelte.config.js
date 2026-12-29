// Tauri doesn't have a Node.js server to do proper SSR
// so we use adapter-static with a fallback to index.html to put the site in SPA mode
// See: https://svelte.dev/docs/kit/single-page-apps
// See: https://v2.tauri.app/start/frontend/sveltekit/ for more info
import adapter from "@sveltejs/adapter-static";

/** @type {import('@sveltejs/kit').Config} */
const config = {
  // SvelteKit 2 generates legacy const tags in its root component. Migrate
  // those declarations before compilation, without editing generated files.
  preprocess: {
    markup({ content, filename }) {
      if (!filename?.replaceAll('\\', '/').endsWith('/.svelte-kit/generated/root.svelte')) return;
      return {
        code: content.replace(/\{@const (\w+) = ([^}\n]+)\}/g, '{const $1 = $derived($2)}'),
      };
    },
  },
  // Keep dev styles with the component JS: WebKit can request a cached
  // component's separate CSS module before the compiler cache is populated.
  // Production builds still extract CSS into static assets.
  vitePlugin: {
    emitCss: process.env.NODE_ENV === 'production',
  },
  kit: {
    adapter: adapter({
      fallback: "index.html",
    }),
  },
};

export default config;
