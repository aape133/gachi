# Stops the build under test (the gachi.exe under target\release) and what it leaves behind:
# its WebView2 processes, which outlive a stopped app now and then and keep the app's data
# folder to themselves, so that no gachi starts ("the resource is in use") until they go.
# Only those started with the test's debugging port are touched: an installed gachi's own
# have none.
Get-Process gachi -ErrorAction SilentlyContinue |
  Where-Object { $_.Path -like '*\target\release\gachi.exe' } |
  Stop-Process -Force
Start-Sleep -Milliseconds 500
Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" |
  Where-Object { $_.CommandLine -like '*app.gachi.desktop\EBWebView*' -and $_.CommandLine -like '*remote-debugging-port=9333*' } |
  ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
