; SID Share 설치 프로그램 추가 작업
; - Windows 방화벽 규칙 등록 (첫 실행 때 허용 창이 뜨지 않도록)
; - 탐색기 우클릭 메뉴 "SID Share로 열기" (파일·폴더)
; - "SID Share로 바로 보내기 ›" 하위 메뉴는 앱이 실행 중에 현재 사용자 레지스트리에 직접 쓴다

!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="SID Share"'
  nsExec::Exec 'netsh advfirewall firewall add rule name="SID Share" dir=in action=allow program="$INSTDIR\sidshare-app.exe" enable=yes profile=any'
  nsExec::Exec 'netsh advfirewall firewall add rule name="SID Share" dir=in action=allow protocol=TCP localport=53317 enable=yes profile=any'
  nsExec::Exec 'netsh advfirewall firewall add rule name="SID Share" dir=in action=allow protocol=UDP localport=53318 enable=yes profile=any'
  ; 휴대폰과 주고받기 (휴대폰 브라우저가 접속하는 웹 서버)
  nsExec::Exec 'netsh advfirewall firewall add rule name="SID Share" dir=in action=allow protocol=TCP localport=53319-53328 enable=yes profile=any'

  WriteRegStr HKLM "Software\Classes\*\shell\SIDShare" "" "SID Share로 열기"
  WriteRegStr HKLM "Software\Classes\*\shell\SIDShare" "Icon" "$INSTDIR\sidshare-app.exe"
  WriteRegStr HKLM "Software\Classes\*\shell\SIDShare\command" "" '"$INSTDIR\sidshare-app.exe" "%1"'
  WriteRegStr HKLM "Software\Classes\Directory\shell\SIDShare" "" "SID Share로 열기"
  WriteRegStr HKLM "Software\Classes\Directory\shell\SIDShare" "Icon" "$INSTDIR\sidshare-app.exe"
  WriteRegStr HKLM "Software\Classes\Directory\shell\SIDShare\command" "" '"$INSTDIR\sidshare-app.exe" "%1"'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="SID Share"'
  DeleteRegKey HKLM "Software\Classes\*\shell\SIDShare"
  DeleteRegKey HKLM "Software\Classes\Directory\shell\SIDShare"
  ; 앱이 만든 "바로 보내기" 하위 메뉴 (현재 사용자)
  DeleteRegKey HKCU "Software\Classes\*\shell\SIDShare.Send"
  DeleteRegKey HKCU "Software\Classes\Directory\shell\SIDShare.Send"
  DeleteRegKey HKCU "Software\Classes\SIDShare.SendMenu"
  ; 컴퓨터를 켤 때 자동 실행 항목
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "SID Share"
!macroend
