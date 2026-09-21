@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c powershell -NoProfile -ExecutionPolicy Bypass -File D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\20260921T164636Z-ed8f01f\outputs\hung-test.ps1 > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a05-hung\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a05-hung\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a05-hung\exitcode.txt"
exit /b %RC%