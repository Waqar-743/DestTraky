import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
// Fonts are bundled locally (no runtime request to Google Fonts): keeps the app fully offline
// and lets the production CSP forbid all remote origins.
import "./fonts.css";
import "./index.css";
import App from "./App";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>
);
