; Build with NSIS 3 using tools/build-windows.ps1. No elevated install or driver changes.
Unicode true
!include "MUI2.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!ifndef APP_VERSION
  !error "APP_VERSION is required"
!endif
!define APP "DeviceBreeder"
!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeviceBreeder"
!define WEBVIEW "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
Name "DeviceBreeder"
OutFile "..\dist\DeviceBreeder-${APP_VERSION}-windows-x64-setup.exe"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\DeviceBreeder"
SetCompressor /SOLID lzma
!define MUI_ICON "..\favicon.ico"
!define MUI_UNICON "..\favicon.ico"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\DeviceBreeder-Desktop.exe"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "DeviceBreeder requires 64-bit Windows." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  SetRegView 32
  ReadRegStr $0 HKLM "${WEBVIEW}" "pv"
  ${If} $0 == ""
  ${OrIf} $0 == "0.0.0.0"
    ReadRegStr $0 HKCU "${WEBVIEW}" "pv"
  ${EndIf}
  ${If} $0 == ""
  ${OrIf} $0 == "0.0.0.0"
    MessageBox MB_YESNO|MB_ICONINFORMATION "Microsoft Edge WebView2 Runtime is required. Install it, then run this setup again. Open the Microsoft download page?" /SD IDNO IDNO skip
    ExecShell "open" "https://developer.microsoft.com/en-us/microsoft-edge/webview2/"
    skip:
    SetErrorLevel 2
    Abort
  ${EndIf}
FunctionEnd

Section "DeviceBreeder"
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  File /oname=DeviceBreeder-Desktop.exe "..\dist\windows\devicebreeder-desktop.exe"
  File "..\dist\windows\devicebreeder.exe"
  !ifdef INCLUDE_WEBVIEW_LOADER
    File "..\dist\windows\WebView2Loader.dll"
  !endif
  File /oname=LICENSE.txt "..\LICENSE"
  File /oname=Liquid-Glass-LICENSE.txt "..\frontend\src\components\liquid-glass\LICENSE"
  File "..\docs\dashboard-notices.txt"
  CreateShortCut "$SMPROGRAMS\DeviceBreeder.lnk" "$INSTDIR\DeviceBreeder-Desktop.exe"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "DeviceBreeder"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" "$INSTDIR\DeviceBreeder-Desktop.exe"
  WriteRegStr HKCU "${UNINSTALL}" "Publisher" "DeviceBreeder contributors"
  WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  Delete "$SMPROGRAMS\DeviceBreeder.lnk"
  Delete "$INSTDIR\DeviceBreeder-Desktop.exe"
  Delete "$INSTDIR\devicebreeder.exe"
  Delete "$INSTDIR\WebView2Loader.dll"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\Liquid-Glass-LICENSE.txt"
  Delete "$INSTDIR\dashboard-notices.txt"
  Delete "$INSTDIR\Uninstall.exe"
  DeleteRegKey HKCU "${UNINSTALL}"
  RMDir "$INSTDIR"
SectionEnd
