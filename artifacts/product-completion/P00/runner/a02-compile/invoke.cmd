@echo off
cd /d "D:\code_ca_nhan\WindAgent-p00-candidate"
cmd /c cargo test --workspace --locked --all-features --no-run > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a02-compile\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a02-compile\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a02-compile\exitcode.txt"
exit /b %RC%