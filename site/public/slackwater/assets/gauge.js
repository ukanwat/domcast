// <tide-gauge>: a tide staff, as a web component. Its shadow root is closed, like many a real one.
import { NOW, tide, clock, CHANNEL } from "/domcast/slackwater/assets/harbour.js";
customElements.define("tide-gauge", class extends HTMLElement {
  static observedAttributes = ["hour"];
  #root = this.attachShadow({ mode: "closed" });
  connectedCallback() {
    this.#root.innerHTML = `<style>
      :host { display: grid; grid-template-columns: 46px 1fr; gap: 16px; container-type: inline-size; }
      .staff { position: relative; height: 148px; border: 1px solid var(--edge); border-radius: 5px; overflow: hidden; background: repeating-linear-gradient(var(--ink) 0 6px, var(--paper) 6px 12px) left / 11px 100% no-repeat, var(--paper); }
      .water { position: absolute; inset: auto 0 0; height: calc(var(--level) * 1%); background: color-mix(in srgb, var(--deep) 78%, transparent); border-top: 1.5px solid var(--water); transition: height .7s cubic-bezier(.22,.8,.26,1); }
      .water::before { content: ""; position: absolute; left: -30px; right: 0; top: -4px; height: 6px; background: radial-gradient(circle at 5px 7px, transparent 5px, var(--water) 5.5px 6.5px, transparent 7px) 0 0 / 10px 6px; animation: lap 3s linear 2; }
      @keyframes lap { to { transform: translateX(30px); } }
      ol { position: absolute; inset: 0 5px 0 auto; margin: 0; padding: 4px 0; list-style: none; display: flex; flex-direction: column; justify-content: space-between; font-family: "Geist Mono"; font-size: 10px; line-height: 1; color: var(--ink-2); }
      b { display: block; font-size: 27px; font-weight: 560; letter-spacing: -.035em; line-height: 1.1; font-variant-numeric: tabular-nums; } p { margin: 3px 0 0; color: var(--ink-3); }
      slot { display: block; margin-top: 12px; }
      @container (max-width: 190px) { b { font-size: 21px; } }
    </style><div class="staff"><div class="water"></div><ol>${[6, 5, 4, 3, 2, 1, 0].map((n) => `<li>${n}</li>`).join("")}</ol></div><div><b></b><p></p><slot></slot></div>`;
    this.attributeChangedCallback();
  }
  attributeChangedCallback() {
    const b = this.#root.querySelector("b"), h = +(this.getAttribute("hour") || NOW);
    if (!b) return;
    this.#root.querySelector(".staff").style.setProperty("--level", ((tide(h) / 6) * 100).toFixed(1));
    b.textContent = `${tide(h).toFixed(1)} m`; b.nextElementSibling.textContent = `${(CHANNEL + tide(h)).toFixed(1)} m in the channel at ${clock(h)}`;
  }
});
