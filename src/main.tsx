import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import ManualPanel from "./ManualPanel";
import SessionCheck from "./SessionCheck";
import "./styles/globals.css";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    {Object.getOwnPropertyDescriptor(window,"__PINFEATHER_FOCUS_EVIDENCE_V1__")?.value === true
      ? <SessionCheck focus panel={new URLSearchParams(window.location.search).get("panel") === "1"} />
      : Object.getOwnPropertyDescriptor(window,"__PINFEATHER_SESSION_CHECK_V1__")?.value === true
      ? <SessionCheck panel={new URLSearchParams(window.location.search).get("panel") === "1"} />
      : new URLSearchParams(window.location.search).get("panel") === "1" ? <ManualPanel /> : <App />}
  </React.StrictMode>,
);
