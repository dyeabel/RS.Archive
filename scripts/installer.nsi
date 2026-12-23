; RS.Archive Windows Installer (per-user NSIS script — no UAC required)
Unicode True
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "0.6.0"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\target\release\RS.Archive-v${APP_VERSION}-windows-x64-setup.exe"
!endif

!define APP_NAME "RS.Archive"
!define APP_PUBLISHER "dyeabel"
!define APP_URL "https://github.com/dyeabel/RS.Archive"
!define APP_EXE "rsarchive-desktop.exe"
!define OLD_UNINSTALL_REG "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustyRAR"
!define UNINSTALL_REG "Software\Microsoft\Windows\CurrentVersion\Uninstall\RS.Archive"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\RS.Archive"
InstallDirRegKey HKCU "${UNINSTALL_REG}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ICON "..\desktop\src-tauri\icons\icon.ico"
!define MUI_UNICON "..\desktop\src-tauri\icons\icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "!${APP_NAME} (Core Application)" SecCore
  SectionIn RO

  ; Ensure any previous running instance is closed cleanly before overwriting binaries
  nsExec::ExecToLog 'taskkill /F /IM "${APP_EXE}"'

  ; Up to version 0.5 the program was RustyRAR. Its uninstaller keeps the settings.
  ReadRegStr $0 HKCU "${OLD_UNINSTALL_REG}" "InstallLocation"
  ${If} $0 != ""
  ${AndIf} ${FileExists} "$0\Uninstall.exe"
    ExecWait '"$0\Uninstall.exe" /S _?=$0'
    Delete "$0\Uninstall.exe"
    RMDir "$0"
  ${EndIf}

  SetOutPath "$INSTDIR"
  File "..\crates\rsarchive-native\target\release\rsarchive-desktop.exe"
  File "..\target\release\rsarchive.exe"
  File "..\README.md"
  File "..\LICENSE"

  ; Start Menu shortcuts
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe"

  ; Notify Windows Shell so taskbar, Start Menu, and Desktop icons refresh immediately
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  nsExec::ExecToLog 'ie4uinit.exe -show'

  ; Uninstaller + Add/Remove Programs (HKCU)
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "${UNINSTALL_REG}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_REG}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_REG}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_REG}" "URLInfoAbout" "${APP_URL}"
  WriteRegStr HKCU "${UNINSTALL_REG}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${UNINSTALL_REG}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_REG}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL_REG}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_REG}" "NoRepair" 1

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTALL_REG}" "EstimatedSize" "$0"
SectionEnd

Section "Desktop Shortcut" SecDesktop
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
SectionEnd

Section "Windows Explorer Integration" SecContext
  nsExec::ExecToLog '"$INSTDIR\${APP_EXE}" --register'
SectionEnd

LangString DESC_SecCore ${LANG_ENGLISH} "Installs RS.Archive Desktop and CLI to your user Programs folder and adds RS.Archive to the Start Menu."
LangString DESC_SecDesktop ${LANG_ENGLISH} "Creates a Desktop shortcut for quick access."
LangString DESC_SecContext ${LANG_ENGLISH} "Adds a RS.Archive menu to the Windows Explorer right-click menu, for packing, extracting, and testing whole selections, and offers RS.Archive as an app for opening archives."

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} $(DESC_SecCore)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} $(DESC_SecDesktop)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecContext} $(DESC_SecContext)
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  nsExec::ExecToLog 'taskkill /F /IM "${APP_EXE}"'
  nsExec::ExecToLog '"$INSTDIR\${APP_EXE}" --unregister'

  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"

  Delete "$INSTDIR\rsarchive-desktop.exe"
  Delete "$INSTDIR\rsarchive.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\Uninstall.exe"
  Delete "$INSTDIR\scripts\install-context-menu.ps1"
  Delete "$INSTDIR\scripts\uninstall-context-menu.ps1"
  RMDir "$INSTDIR\scripts"
  RMDir /r "$INSTDIR\update.staging"
  RMDir /r "$INSTDIR\update.old"
  Delete "$INSTDIR\update.lock"
  Delete "$INSTDIR\update.log"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINSTALL_REG}"
SectionEnd
