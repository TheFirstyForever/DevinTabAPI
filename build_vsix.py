# -*- coding: utf-8 -*-
# Builds subagent-viewer.vsix from ext/ — a vsix is a zip with a specific layout.
import os, zipfile

ROOT = os.path.dirname(os.path.abspath(__file__))
EXT = os.path.join(ROOT, "ext")
OUT = os.path.join(ROOT, "subagent-viewer-0.2.0.vsix")

CONTENT_TYPES = """<?xml version="1.0" encoding="utf-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension=".json" ContentType="application/json"/>
<Default Extension=".js" ContentType="application/javascript"/>
<Default Extension=".py" ContentType="text/plain"/>
<Default Extension=".vsixmanifest" ContentType="text/xml"/>
</Types>"""

MANIFEST = """<?xml version="1.0" encoding="utf-8"?>
<PackageManifest Version="2.0.0" xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011">
<Metadata>
<Identity Language="en-US" Id="subagent-viewer" Version="0.2.0" Publisher="local"/>
<DisplayName>Subagent Viewer</DisplayName>
<Description xml:space="preserve">View Devin subagent conversations as clean chats</Description>
</Metadata>
<Installation><InstallationTarget Id="Microsoft.VisualStudio.Code"/></Installation>
<Assets><Asset Type="Microsoft.VisualStudio.Code.Manifest" Path="extension/package.json" Addressable="true"/></Assets>
</PackageManifest>"""

def main():
    with zipfile.ZipFile(OUT, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("[Content_Types].xml", CONTENT_TYPES)
        z.writestr("extension.vsixmanifest", MANIFEST)
        for name in ("package.json", "extension.js", "extractor.py"):
            z.write(os.path.join(EXT, name), "extension/" + name)
        z.write(os.path.join(EXT, "media", "icon.svg"), "extension/media/icon.svg")
    print("built:", OUT)
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
