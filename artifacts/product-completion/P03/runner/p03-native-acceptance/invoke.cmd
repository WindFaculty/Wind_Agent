@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c rtk proxy cargo test -p wind-host --test p03_integration_dispatch --locked -- --nocapture > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P03\runner\p03-native-acceptance\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P03\runner\p03-native-acceptance\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P03\runner\p03-native-acceptance\exitcode.txt"
exit /b %RC%