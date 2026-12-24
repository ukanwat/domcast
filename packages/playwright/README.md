# @domcast/playwright

Records a Playwright page to a `.dcast` file, with the recorder `domcast rec` uses (compiled to
WebAssembly) over a CDP session. Chromium only.

```js
import { chromium } from "playwright";
import { attachDomcast } from "@domcast/playwright";

const browser = await chromium.launch();
const page = await browser.newPage();
const rec = await attachDomcast(page, { url: "https://example.com" });
await rec.mark("loaded");
const { bytes, report } = await rec.save("example.dcast");
await browser.close();
```

[domcast](https://github.com/ukanwat/domcast) · [Docs](https://ukanwat.github.io/domcast/docs/) · MIT
