@echo off
cd /d "D:\code_ca_nhan\WindAgent-p00-candidate"
cmd /c D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\20260921T164636Z-ed8f01f\outputs\fairness-repeat.cmd > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\flake-fairness\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\flake-fairness\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\flake-fairness\exitcode.txt"
exit /b %RC%