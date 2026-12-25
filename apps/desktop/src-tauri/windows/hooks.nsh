; The machine service goes on without the app while machines run, so its file
; may be in use. The machines themselves are other processes and stay; the next
; start of the app finds them again. Only the copy in this folder is stopped.
!macro STOP_MACHINE_SERVICE
  nsExec::Exec `powershell.exe -NoProfile -NonInteractive -Command "Get-Process windagent-vm-service -ErrorAction SilentlyContinue | Where-Object Path -eq '$INSTDIR\windagent-vm-service.exe' | ForEach-Object { $$_.Kill(); $$_.WaitForExit(5000) }"`
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro STOP_MACHINE_SERVICE
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro STOP_MACHINE_SERVICE
!macroend
