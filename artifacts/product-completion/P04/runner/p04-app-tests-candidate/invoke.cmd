@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c cargo test -p wind-desktop-app --test p04_desktop_alpha -- --test-threads=1 --nocapture > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-app-tests-candidate\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-app-tests-candidate\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-app-tests-candidate\exitcode.txt"
exit /b %RC%