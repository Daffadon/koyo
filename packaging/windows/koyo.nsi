Unicode true

!include "MUI2.nsh"

!ifndef VERSION
  !error "VERSION must be defined (for example, makensis /DVERSION=1.2.3 packaging/windows/koyo.nsi)"
!endif
!ifndef ICON
  !define ICON "../../koyo/assets/koyo.ico"
!endif
!ifndef EXE
  !define EXE "../../target/x86_64-pc-windows-msvc/release/koyo.exe"
!endif
!ifndef OUTFILE
  !define OUTFILE "../../koyo-windows-x64-setup.exe"
!endif

Name "Koyo"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Koyo"
InstallDirRegKey HKCU "Software\Koyo" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\koyo.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch Koyo"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Koyo" SecMain
  SetShellVarContext current
  ; A windowless Koyo left behind by an interrupted exit would keep koyo.exe
  ; locked and make File fail. Visible windows are left for the user to close.
  nsExec::Exec '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -WindowStyle Hidden -Command "Get-Process -Name koyo -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -eq 0 } | Stop-Process -Force"'
  Pop $0
  SetOutPath "$INSTDIR"
  File "${EXE}"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateShortCut "$SMPROGRAMS\Koyo.lnk" "$INSTDIR\koyo.exe" "" "$INSTDIR\koyo.exe" 0
  CreateShortCut "$DESKTOP\Koyo.lnk" "$INSTDIR\koyo.exe" "" "$INSTDIR\koyo.exe" 0

  WriteRegStr HKCU "Software\Koyo" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Koyo" "DisplayName" "Koyo"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Koyo" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Koyo" "Publisher" "Daffadon"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Koyo" "DisplayIcon" "$INSTDIR\koyo.exe,0"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Koyo" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Koyo" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Koyo" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Koyo" "NoRepair" 1
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  Delete "$SMPROGRAMS\Koyo.lnk"
  Delete "$DESKTOP\Koyo.lnk"
  Delete "$INSTDIR\koyo.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Koyo"
  DeleteRegKey HKCU "Software\Koyo"
SectionEnd
