import type { CSSProperties } from "react";

export const overlayStyle: CSSProperties = {
  position: "fixed",
  inset: 0,
  background: "rgba(4, 6, 12, 0.82)",
  backdropFilter: "blur(6px)",
  zIndex: 2000,
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
};

export const panelStyle: CSSProperties = {
  width: "min(1400px, 94vw)",
  height: "min(880px, 92vh)",
  background: "#0b0e16",
  border: "1px solid #232a3a",
  borderRadius: 12,
  display: "flex",
  flexDirection: "column",
  overflow: "hidden",
  boxShadow: "0 24px 64px rgba(0,0,0,0.55)",
};

export const toolbarStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: 8,
  padding: "10px 12px",
  borderBottom: "1px solid #1c2230",
  color: "#dbe2f0",
  fontSize: 13,
};

export const toolbarRowStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: 8,
  minWidth: 0,
};

export const labelStyle: CSSProperties = {
  color: "#8b93a7",
  fontSize: 12,
};

export const inputStyle: CSSProperties = {
  background: "#111726",
  border: "1px solid #2a3348",
  color: "#e6ebf7",
  borderRadius: 6,
  padding: "5px 8px",
  fontSize: 13,
  width: 150,
};

export const buttonStyle: CSSProperties = {
  background: "#24304a",
  border: "1px solid #33425f",
  color: "#e6ebf7",
  borderRadius: 6,
  padding: "5px 12px",
  fontSize: 13,
  cursor: "pointer",
};

export const statusStyle: CSSProperties = {
  color: "#8b93a7",
  fontSize: 12,
  marginLeft: 8,
  whiteSpace: "nowrap",
  overflow: "hidden",
  textOverflow: "ellipsis",
};

export const stageStyle: CSSProperties = {
  position: "relative",
  flex: 1,
  minHeight: 0,
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
  background: "#000",
  padding: 8,
};
