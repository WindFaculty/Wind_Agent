@echo off
cd /d "D:\code_ca_nhan\WindAgent-p00-candidate"
cmd /c cargo build --workspace --locked > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a01-build\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a01-build\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a01-build\exitcode.txt"
exit /b %RC%