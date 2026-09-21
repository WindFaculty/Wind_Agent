@echo off
cd /d "D:\code_ca_nhan\WindAgent-p00-candidate"
cmd /c powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test.ps1 > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a02-full-suite\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a02-full-suite\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a02-full-suite\exitcode.txt"
exit /b %RC%