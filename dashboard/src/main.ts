import { LanguageProvider } from "./locale";
import { createRoot } from "react-dom/client";
import { createElement } from "react";
import { App } from "./App";
import "./style.css";

const root = createRoot(document.getElementById("app")!);
root.render(createElement(LanguageProvider, null, createElement(App)));
window.addEventListener("pagehide", () => root.unmount());
window.addEventListener("pageshow", (e) => {
  if (e.persisted) location.reload();
});
