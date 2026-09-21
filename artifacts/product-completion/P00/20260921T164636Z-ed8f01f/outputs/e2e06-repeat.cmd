@echo off
setlocal
set FAIL=0
for /L %%i in (1,1,5) do (
  echo === iteration %%i ===
  cargo test -p wind-runtime --test g04_e2e e2e_06_cancel_terminates_a_running_process -- --test-threads=1
  if errorlevel 1 set FAIL=1
)
echo repeat_fail=%FAIL%
exit /b %FAIL%
