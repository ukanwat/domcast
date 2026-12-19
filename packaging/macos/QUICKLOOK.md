# Quick Look preview for `.dcast` (design note, not built)

Goal: press Space on a `.dcast` in Finder and see the recording, playable, without
opening Domcast.app.

## Feasibility check (2026-12-21, this Mac)

| Need | Status |
|---|---|
| Xcode + macOS SDK | Xcode 26.1.1 (17B100), macOS 26.1 SDK: present |
| Template | `Quick Look Preview Extension.xctemplate`: present |
| Code-signing identity | **none** (`security find-identity -v -p codesigning` → 0) |

**Not built.** Quick Look only loads preview extensions that are code signed and
sandboxed (`com.apple.security.app-sandbox`), and they must be embedded in an app that
Launch Services has registered. That means signing, even if only ad hoc ("Sign to Run
Locally"), plus system-wide registration of the extension. This task allows no signing
and no changes to the person's system, so the steps are written down instead. Nothing
below needs a paid Apple Developer account for local use. Distribution to other Macs
does need one (Developer ID + notarization).

## Design

- **View-based** extension (`QLPreviewingController` with an `NSViewController`), not
  data-based. Data-based `QLPreviewReply` HTML previews run **without JavaScript**,
  so the player can't run there. A view-based controller can host a `WKWebView`
  with JavaScript on.
- The `WKWebView` loads the same page the native viewer serves: `index.html`,
  `viewer.js`, `player.min.js` from `crates/domcast-viewer/src/ui/` and `assets/`,
  copied into the appex `Resources/`. A `WKURLSchemeHandler` for `domcast://`
  answers `/`, `/player.js`, `/viewer.js`, `/config.js` and `/rec/1.dcast` (the file
  Quick Look hands over in `preparePreviewOfFile(at:)`). Same CSP, no network
  entitlement, so the sandbox blocks remote loads as a second layer.
- `config.js`: `{startMs: 0, autoplay: true, loopPlayback: true, copyMode: false,
  snapshot: false, nativeMenu: true}`.
- The extension sends the completion handler only after the page posts `{"t":"ready"}`
  (a `WKScriptMessageHandler` named `ipc` mirrors wry's `window.ipc.postMessage`),
  with a 3 s cap so Finder never hangs.
- Size: set `preferredContentSize` to the recording viewport (from `meta.viewport`)
  plus 41 px for the control bar.
- Thumbnails (Finder icons) are a separate `QLThumbnailProvider` extension. It could
  snapshot the first keyframe offscreen with `WKWebView.takeSnapshot` (the same
  technique as the viewer's hidden `--snapshot`). Optional, and the same signing
  constraints apply.

## Exact steps

1. Xcode → File → New → Project → macOS → App. Name `DomcastQL`, bundle id
   `dev.domcast.viewer.host`, Swift, no tests. (This host app can later be replaced by
   Domcast.app itself: add the extension target to the same project that wraps the Rust
   binary, or copy the built `.appex` into `Domcast.app/Contents/PlugIns/`.)
2. File → New → Target → macOS → **Quick Look Preview Extension**. Name
   `DomcastPreview`, bundle id `dev.domcast.viewer.preview`, embed in `DomcastQL`.
3. In the extension `Info.plist`, under `NSExtension` → `NSExtensionAttributes`:
   ```xml
   <key>QLSupportedContentTypes</key>
   <array><string>dev.domcast.dcast</string></array>
   <key>QLSupportsSearchableItems</key><false/>
   ```
   Copy the `UTExportedTypeDeclarations` block from `packaging/macos/Info.plist`
   into the **host app's** Info.plist (Quick Look matches on the UTI).
4. Add `index.html`, `viewer.js` and `player.min.js` to the extension target
   (Copy Bundle Resources).
5. Replace `PreviewViewController.swift` with:
   ```swift
   import Cocoa, Quartz, WebKit

   final class PreviewViewController: NSViewController, QLPreviewingController,
                                      WKURLSchemeHandler, WKScriptMessageHandler {
       private var web: WKWebView!
       private var file: URL?
       private var done: ((Error?) -> Void)?

       override func loadView() {
           let cfg = WKWebViewConfiguration()
           cfg.setURLSchemeHandler(self, forURLScheme: "domcast")
           cfg.userContentController.add(self, name: "ipc")
           cfg.userContentController.addUserScript(WKUserScript(
               source: "window.ipc={postMessage:m=>webkit.messageHandlers.ipc.postMessage(m)}",
               injectionTime: .atDocumentStart, forMainFrameOnly: true))
           web = WKWebView(frame: .zero, configuration: cfg)
           view = web
       }

       func preparePreviewOfFile(at url: URL, completionHandler handler: @escaping (Error?) -> Void) {
           file = url; done = handler
           web.load(URLRequest(url: URL(string: "domcast://localhost/")!))
           DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [weak self] in self?.finish() }
       }

       private func finish() { done?(nil); done = nil }

       func userContentController(_ c: WKUserContentController, didReceive m: WKScriptMessage) {
           if let s = m.body as? String, s.contains("\"ready\"") { finish() }
       }

       func webView(_ w: WKWebView, start task: WKURLSchemeTask) {
           let path = task.request.url?.path ?? "/"
           let res = Bundle(for: Self.self).resourceURL!
           var body = Data(), mime = "text/javascript"
           switch path {
           case "/", "/index.html": body = (try? Data(contentsOf: res.appendingPathComponent("index.html"))) ?? Data(); mime = "text/html"
           case "/player.js": body = (try? Data(contentsOf: res.appendingPathComponent("player.min.js"))) ?? Data()
           case "/viewer.js": body = (try? Data(contentsOf: res.appendingPathComponent("viewer.js"))) ?? Data()
           case "/config.js": body = Data(#"window.__dcastViewer={"startMs":0,"autoplay":true,"loopPlayback":true,"copyMode":false,"snapshot":false,"nativeMenu":true,"src":"/rec/1.dcast"};"#.utf8)
           case "/rec/1.dcast": body = file.flatMap { try? Data(contentsOf: $0) } ?? Data(); mime = "application/x-dcast"
           default: break
           }
           let r = HTTPURLResponse(url: task.request.url!, statusCode: body.isEmpty ? 404 : 200,
                                   httpVersion: "HTTP/1.1", headerFields: ["Content-Type": mime])!
           task.didReceive(r); task.didReceive(body); task.didFinish()
       }
       func webView(_ w: WKWebView, stop task: WKURLSchemeTask) {}
   }
   ```
6. Signing & Capabilities for **both** targets: Team = None / "Sign to Run Locally";
   App Sandbox ON with **no** network or file entitlements. Quick Look grants read
   access to the previewed file.
7. Build: `xcodebuild -scheme DomcastQL -configuration Release build`. Copy the built
   `DomcastQL.app` to `/Applications`, open it once so Launch Services registers it,
   then check:
   ```sh
   pluginkit -m -v -i dev.domcast.viewer.preview   # listed and enabled
   qlmanage -r && qlmanage -p sample.dcast          # preview window plays the recording
   ```
   If not listed: System Settings → General → Login Items & Extensions → Quick Look →
   enable "DomcastPreview".

## Risks to check when it's built

- `DecompressionStream`, used by the player, is available in WKWebView on macOS 13+.
  Fine inside extensions, but untested there.
- The extension memory limit (about 120 MB on some versions): very large recordings
  may need a "too large to preview, open in Domcast" fallback, decided by file size.
