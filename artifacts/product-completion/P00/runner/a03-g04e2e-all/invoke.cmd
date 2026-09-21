@echo off
cd /d "D:\code_ca_nhan\WindAgent-p00-candidate"
cmd /c cargo test -p wind-runtime --test g04_e2e -- --test-threads=1 > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a03-g04e2e-all\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a03-g04e2e-all\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a03-g04e2e-all\exitcode.txt"
exit /b %RC%