; UNTESTED: never built or run on Windows. Unsigned per-user installer for domcast
; that registers .dcast -> `domcast.exe play "%1"`.
;
; Build (on Windows, NSIS 3.x):  makensis /DVERSION=1.0.0 /DEXE=path\to\domcast.exe installer.nsi
; Needs the Microsoft Edge WebView2 Runtime (preinstalled on Windows 11 and current
; Windows 10); the viewer fails to open a window without it, so the installer checks.

Unicode true
!ifndef VERSION
  !define VERSION "1.0.0"
!endif
!ifndef EXE
  !define EXE "..\..\target\release\domcast.exe"
!endif

Name "domcast ${VERSION}"
OutFile "domcast-${VERSION}-setup.exe"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\domcast"
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!define SHCNE_ASSOCCHANGED 0x08000000
!define SHCNF_IDLIST 0
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\domcast"
!define WV2_CLIENT "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"

Function CheckWebView2
  ; WebView2 Evergreen Runtime registers its version under one of these keys.
  ReadRegStr $0 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\${WV2_CLIENT}" "pv"
  StrCmp $0 "" 0 found
  ReadRegStr $0 HKCU "Software\Microsoft\EdgeUpdate\Clients\${WV2_CLIENT}" "pv"
  StrCmp $0 "" 0 found
  MessageBox MB_OK|MB_ICONEXCLAMATION "domcast play needs the Microsoft Edge WebView2 Runtime.$\r$\nInstall it from https://go.microsoft.com/fwlink/p/?LinkId=2124703 and run domcast play again."
  found:
FunctionEnd

Section "domcast"
  Call CheckWebView2
  SetOutPath "$INSTDIR"
  File "/oname=domcast.exe" "${EXE}"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; .dcast -> Domcast.Recording -> domcast.exe play "%1"   (same keys as domcast.reg)
  WriteRegStr HKCU "Software\Classes\.dcast" "" "Domcast.Recording"
  WriteRegStr HKCU "Software\Classes\.dcast" "Content Type" "application/x-dcast"
  WriteRegStr HKCU "Software\Classes\.dcast" "PerceivedType" "document"
  WriteRegStr HKCU "Software\Classes\.dcast\OpenWithProgids" "Domcast.Recording" ""
  WriteRegStr HKCU "Software\Classes\Domcast.Recording" "" "Domcast Recording"
  WriteRegStr HKCU "Software\Classes\Domcast.Recording" "FriendlyTypeName" "Domcast Recording"
  WriteRegStr HKCU "Software\Classes\Domcast.Recording\DefaultIcon" "" '"$INSTDIR\domcast.exe",0'
  WriteRegStr HKCU "Software\Classes\Domcast.Recording\shell" "" "open"
  WriteRegStr HKCU "Software\Classes\Domcast.Recording\shell\open" "" "Play"
  WriteRegStr HKCU "Software\Classes\Domcast.Recording\shell\open\command" "" '"$INSTDIR\domcast.exe" play "%1"'
  WriteRegStr HKCU "Software\Classes\Applications\domcast.exe\SupportedTypes" ".dcast" ""
  WriteRegStr HKCU "Software\Classes\Applications\domcast.exe\shell\open\command" "" '"$INSTDIR\domcast.exe" play "%1"'

  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "domcast"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "domcast"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  ; Tell Explorer the association changed.
  System::Call 'shell32::SHChangeNotify(i ${SHCNE_ASSOCCHANGED}, i ${SHCNF_IDLIST}, p 0, p 0)'
SectionEnd

Section "Uninstall"
  DeleteRegKey HKCU "Software\Classes\Domcast.Recording"
  DeleteRegKey HKCU "Software\Classes\Applications\domcast.exe"
  DeleteRegValue HKCU "Software\Classes\.dcast\OpenWithProgids" "Domcast.Recording"
  ReadRegStr $0 HKCU "Software\Classes\.dcast" ""
  StrCmp $0 "Domcast.Recording" 0 +2
    DeleteRegKey HKCU "Software\Classes\.dcast"
  DeleteRegKey HKCU "${UNINST_KEY}"
  Delete "$INSTDIR\domcast.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  System::Call 'shell32::SHChangeNotify(i ${SHCNE_ASSOCCHANGED}, i ${SHCNF_IDLIST}, p 0, p 0)'
SectionEnd
