!macro customUnInstall
  ${IfNot} ${isUpdated}
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "day.killjoy.app"
    Delete "$APPDATA\Killjoy\service-enabled"
    Delete /REBOOTOK "$APPDATA\Killjoy\service\killjoy-windows-service.exe"
  ${EndIf}
!macroend
