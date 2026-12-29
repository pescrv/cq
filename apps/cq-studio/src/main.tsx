import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./styles.css";
import { applyColorMode, loadColorMode } from "./lib/colorMode";
import { initLang } from "./lib/i18n";

applyColorMode(loadColorMode());
initLang(window.localStorage, navigator.languages ?? [navigator.language]);

const rootEl = document.getElementById("root");
if (!rootEl) {
  throw new Error("Missing #root mount element");
}

createRoot(rootEl).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
