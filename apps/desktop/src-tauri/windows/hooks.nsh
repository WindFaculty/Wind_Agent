; The machine service goes on without the app while machines run, so its file
; may be in use. The machines themselves are other processes and stay; the next
; start of the app finds them again. Only the copy in this folder is stopped.
; The installer is a 32-bit program: only CIM tells it the path of a 64-bit one.
!macro STOP_MACHINE_SERVICE
  nsExec::Exec `powershell.exe -NoProfile -NonInteractive -Command "Get-CimInstance Win32_Process | Where-Object ExecutablePath -eq '$INSTDIR\windagent-vm-service.exe' | ForEach-Object { $$p = Get-Process -Id $$_.ProcessId; $$p.Kill(); $$p.WaitForExit(5000) }"`
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro STOP_MACHINE_SERVICE
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro STOP_MACHINE_SERVICE
!macroend
