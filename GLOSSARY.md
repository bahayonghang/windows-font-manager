# Windows Font Manager

A Windows desktop app that finds every font on the machine and in the user's own folders, previews each one in its own letterforms, and lets the user decide which ones other applications can see.

## Fonts

**Font file**:
A file on disk that holds one or more **Faces** (`.ttf`, `.otf`, `.ttc`, `.otc`, `.woff`).
_Avoid_: font (ambiguous), typeface file

**Face**:
One font inside a **Font file**, identified by the file and its index within it; for example "Noto Sans SC Bold".
_Avoid_: font, style, variant

**Family**:
The **Faces** that share a family name, shown together as one entry.
_Avoid_: typeface, font group

**Style**:
The name that tells **Faces** of one **Family** apart ("Regular", "Bold Italic").
_Avoid_: weight (a weight is only one part of a style)

**Variable face**:
A **Face** whose design varies continuously along axes such as weight or width.

## Where fonts come from

**Source**:
Where a **Face** was found: the system folder, the per-user folder, or a **Library**.

**System font**:
A **Face** that Windows itself owns. The app shows it but never deactivates it.
_Avoid_: built-in font, protected font

**User font**:
A **Face** installed for the current Windows user outside any **Library**.

**Library**:
A folder the app manages, holding **Font files** the user brought in. Its **Faces** stay in place when activated.
_Avoid_: repository, font folder, vault

**Import**:
Copying **Font files** into a **Library**. Importing does not activate anything.
_Avoid_: install, add

## Availability

**Active**:
A **Face** that other applications on this machine can use.
_Avoid_: installed, enabled, loaded

**Activate** / **Deactivate**:
Making a **Face** **Active**, or no longer **Active**, without moving or deleting its **Font file**. Both survive a restart.
_Avoid_: install / uninstall, enable / disable

**Session activation**:
An activation that lasts only until the app quits.
_Avoid_: temporary install

**Trash**:
The app's holding area for removed **Font files**, from which they can be restored or deleted for good.
_Avoid_: recycle bin (that is Windows' own)

## Curation

**Favorite**:
A **Family** the user has starred.

**Collection**:
A named set of **Families** chosen by the user, which can be activated together.
_Avoid_: group, set, folder

**Tag**:
A short user label attached to a **Family**.
_Avoid_: category, label

**Snapshot**:
A saved record of which **Faces** were **Active** at one moment, identified by exact **Face** identity, which can be restored later.
_Avoid_: profile, preset

**Safety snapshot**:
An automatic **Snapshot** captured immediately before a broad or destructive change, so the prior active set can be restored in one step.
_Avoid_: auto-backup

**License verdict**:
The automatic or user-overridden usage classification of a **Family** (`free_commercial`, `free_personal`, `paid`, or `unknown`), paired with the source evidence it was derived from.
_Avoid_: copyright status, license type

## Previewing

**Preview text**:
The sample text the user types once and sees rendered in every **Face**.
_Avoid_: sample, pangram

**Specimen**:
A large, multi-size showing of one **Face** for close inspection.
_Avoid_: waterfall (that is one kind of specimen)

## Agent control

**Agent client**:
An external AI Agent or script invoking the app through its CLI, MCP, or local HTTP surface, optionally carrying a client identity for permission scoping.
_Avoid_: plugin, bot

**Audit log**:
The append-only record of state-changing actions taken on **Faces**, **Libraries**, curation data, or **Snapshots**, including the caller identity and outcome.
_Avoid_: history, activity feed
