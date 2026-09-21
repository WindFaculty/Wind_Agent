@echo off
setlocal
set FAIL=0
for /L %%i in (1,1,20) do (
  echo === iteration %%i ===
  cargo test -p wind-router --test router_dispatch_wait session_fairness_serves_a_late_session -- --exact --test-threads=1
  if errorlevel 1 set /a FAIL+=1
)
echo fairness_failures=%FAIL%
exit /b %FAIL%
