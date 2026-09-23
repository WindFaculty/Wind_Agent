# CUA-05 desktop evidence

`wind-integration-cua` now has an exact-window translator for `list_windows` and a UIA `click` request. The translator matches PID and HWND against a caller-supplied Wind `AppIdentity`, requires a trusted host `TargetProof` for process generation and workspace both before and after discovery, and refuses zero or duplicate matches. It never selects by title or foreground position. Component tests cover exact match, missing window, duplicate window, and failed host proof.

This is a protocol/component result only. No trusted host proof implementation or Driver process is wired into the production desktop adapter. No screenshot, accessibility observation, text entry, keyboard, scroll, or real application action has been accepted. Simple Windows app, VS Code, and WindAgent Tauri acceptance are **NOT RUN** because no pinned Driver binary is available. The current desktop fixture remains the only implemented `DesktopBridge`.
