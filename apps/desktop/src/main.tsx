import React from "react";
import ReactDOM from "react-dom/client";
import { App } from "./App";
import { ScreenViewer } from "./components/ScreenViewer";
import "./styles.css";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    {new URLSearchParams(location.search).has("viewer") ? <ScreenViewer /> : <App />}
  </React.StrictMode>
);
