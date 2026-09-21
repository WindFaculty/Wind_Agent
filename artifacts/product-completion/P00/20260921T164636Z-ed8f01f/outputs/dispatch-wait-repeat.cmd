@echo off
setlocal
set FAIL=0
for /L %%i in (1,1,15) do (
  echo === iteration %%i ===
  cargo test -p wind-router --test router_dispatch_wait
  if errorlevel 1 set /a FAIL+=1
)
echo dispatch_wait_failures=%FAIL%
exit /b %FAIL%
