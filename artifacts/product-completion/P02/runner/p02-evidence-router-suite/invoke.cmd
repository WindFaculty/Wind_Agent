@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c cargo test -p wind-router --locked > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P02\runner\p02-evidence-router-suite\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P02\runner\p02-evidence-router-suite\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P02\runner\p02-evidence-router-suite\exitcode.txt"
exit /b %RC%