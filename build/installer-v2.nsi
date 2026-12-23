Unicode true

!include "MUI2.nsh"

!define APP_NAME "FRP 控制台"
!define EXE_NAME "frp-console.exe"
!define MUI_ICON "icon.ico"
!define MUI_UNICON "icon.ico"
!ifndef APP_VERSION
  !define APP_VERSION "2.0.5"
!endif

Name "${APP_NAME} ${APP_VERSION}"
OutFile "FRP-Console-Setup-${APP_VERSION}-x64.exe"
InstallDir "$LOCALAPPDATA\Programs\FRP-Console-v2"
RequestExecutionLevel user

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"

Section "Main"
  ; 覆盖安装前先平滑结束正在托盘常驻的旧版进程，避免 frp-console.exe 被占用导致写入失败
  nsExec::ExecToLog 'taskkill /F /IM ${EXE_NAME}'
  Sleep 500

  SetOutPath "$INSTDIR"
  File "frp-console.exe"

  SetOutPath "$INSTDIR\resources\frpc"
  File /nonfatal "resources\frpc\frpc.exe"

  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${EXE_NAME}"
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${EXE_NAME}"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
SectionEnd

Section "Uninstall"
  nsExec::ExecToLog 'taskkill /F /IM ${EXE_NAME}'
  Sleep 500

  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"
  Delete "$INSTDIR\${EXE_NAME}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\resources"
  RMDir "$INSTDIR"
SectionEnd
