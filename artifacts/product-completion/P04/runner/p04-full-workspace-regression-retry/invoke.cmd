@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c cargo test --workspace --locked > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-full-workspace-regression-retry\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-full-workspace-regression-retry\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-full-workspace-regression-retry\exitcode.txt"
exit /b %RC%