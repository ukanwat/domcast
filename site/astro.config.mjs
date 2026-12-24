// @ts-check
import { defineConfig } from "astro/config";
import starlight from "@astrojs/starlight";

// The site is served at utkarshkanwat.com/domcast/ through a rewrite from his main site,
// so everything (pages, _astro assets, fonts, Pagefind index, sitemap) must live under
// /domcast/. `base` makes every URL start with /domcast/, and building into dist/domcast
// makes the files sit at the same paths. check-isolation.mjs enforces it after each build.
const BASE = "/domcast";

// Where a page's files (scripts, CSS, fonts, recordings) load from. The Pages build sets it to the
// Pages origin, so a visit through utkarshkanwat.com sends only the HTML through the main site's
// rewrite. Unset (local builds), files load from the page's own origin.
const FILES = (process.env.SITE_FILES_ORIGIN || "") + BASE;

// Browser storage is shared with the main site (same origin), so Starlight's keys get a
// `domcast:` prefix: the theme key through component overrides (src/components/starlight/),
// the sidebar and tabs keys by rewriting Starlight's modules at build time.
const STORAGE_KEYS = [
  ["'starlight-theme'", "'domcast:theme'"],
  ["'sl-sidebar-state'", "'domcast:sidebar-state'"],
  ['"sl-sidebar-state"', '"domcast:sidebar-state"'],
  ['"starlight-theme"', '"domcast:theme"'],
  ["`starlight-synced-tabs__", "`domcast:synced-tabs__"],
  ["'starlight-synced-tabs__'", "'domcast:synced-tabs__'"],
];
function prefixStorageKeys() {
  return {
    name: "domcast-prefix-storage-keys",
    enforce: "pre",
    transform(code, id) {
      if (!id.includes("@astrojs/starlight") && !id.includes("@astrojs+starlight")) return null;
      let out = code;
      for (const [from, to] of STORAGE_KEYS) out = out.replaceAll(from, to);
      return out === code ? null : { code: out, map: null };
    },
  };
}

export default defineConfig({
  site: "https://utkarshkanwat.com",
  base: BASE,
  trailingSlash: "always",
  outDir: "./dist/domcast",
  build: { assets: "_astro", ...(FILES !== BASE && { assetsPrefix: FILES }) },
  vite: { define: { __FILES__: JSON.stringify(`${FILES}/`) }, plugins: [prefixStorageKeys()] },
  integrations: [
    starlight({
      title: "domcast",
      description: "Screen recordings you can edit like code.",
      favicon: "/favicon.svg",
      social: [{ icon: "github", label: "GitHub", href: "https://github.com/ukanwat/domcast" }],
      customCss: ["./src/styles/fonts.css", "./src/styles/starlight.css"],
      components: {
        ThemeProvider: "./src/components/starlight/ThemeProvider.astro",
        ThemeSelect: "./src/components/starlight/ThemeSelect.astro",
      },
      lastUpdated: false,
      pagination: true,
      tableOfContents: { minHeadingLevel: 2, maxHeadingLevel: 3 },
      sidebar: [
        { label: "Start here", items: ["docs", "docs/getting-started"] },
        { label: "CLI", items: [{ autogenerate: { directory: "docs/cli" } }] },
        {
          label: "Libraries",
          items: ["docs/player", "docs/core", "docs/engine"],
        },
        {
          label: "Apps",
          items: ["docs/extension", "docs/viewer"],
        },
        { label: "Agents", items: ["docs/agents"] },
        { label: "Reference", items: ["docs/format", "docs/architecture", "docs/limits"] },
        { label: "Experimental", items: ["docs/streaming", "docs/cli/live"] },
      ],
    }),
  ],
});
