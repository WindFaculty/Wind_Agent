@echo off
cd /d "C:\Users\Admin\AppData\Local\Temp\opencode\p00-a04\upgrade"
cmd /c D:\code_ca_nhan\WindAgent-p00-candidate\target\debug\wind-host.exe --channel p00-upgrade --workspace C:\Users\Admin\AppData\Local\Temp\opencode\p00-a04\upgrade --offline --max-clients 4 > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a04-upgrade-host\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a04-upgrade-host\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a04-upgrade-host\exitcode.txt"
exit /b %RC%