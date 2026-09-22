@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c cargo test -p wind-router --locked > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P02\runner\p02-router-suite-2\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P02\runner\p02-router-suite-2\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P02\runner\p02-router-suite-2\exitcode.txt"
exit /b %RC%