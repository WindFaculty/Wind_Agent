@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c cargo test -p wind-router --locked > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P02\runner\p02-router-suite-final\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P02\runner\p02-router-suite-final\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P02\runner\p02-router-suite-final\exitcode.txt"
exit /b %RC%