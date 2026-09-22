@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c rtk proxy cargo test --workspace --locked --all-features > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P03\runner\p03-full-regression-rerun\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P03\runner\p03-full-regression-rerun\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P03\runner\p03-full-regression-rerun\exitcode.txt"
exit /b %RC%