import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@medcontour/ui/tokens.css";
import "@medcontour/ui/base.css";
import { App } from "./app/App";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>
);
