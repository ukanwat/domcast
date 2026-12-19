import { createPlayer } from "./player";
import { decodeDcast, decodeDcastBuffer } from "./decode";
import { DomcastPlayerElement, defineDomcastElement } from "./element";

defineDomcastElement();

const api = { createPlayer, decodeDcast, decodeDcastBuffer, DomcastPlayerElement };

if (typeof window !== "undefined") {
  (window as unknown as { domcast: typeof api }).domcast = api;
}

export { createPlayer, decodeDcast, decodeDcastBuffer, DomcastPlayerElement, defineDomcastElement };
export default api;
