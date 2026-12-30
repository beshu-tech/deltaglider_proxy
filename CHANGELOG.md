# Changelog

## Unreleased

### Changed

- In the new interface, two writes to one group, user, provider or rule that the same page starts together no longer refuse each other (UX hunt r53). Before, a description that you typed and a click on Remove for a member went out with the same row version, and one of them got `409` with a line that blamed "another admin" for your own change. Now the page sends the writes of one row one after the other, and each one sends the version that the write before it answered. A change of another admin is still refused and named. The same holds for Delete Group, Duplicate Group, Duplicate User and a bulk Enable or Disable of users: each waits for the earlier writes of the page on its rows. A row that the page reads (for example the group when you start to type a description) is marked in the write order of its row, so a write that comes later follows every write of the page after that mark, also when the earlier writes have already ended. The Delete button of the classic group editor stays off while its Save runs.
- In the new interface, Delete User and Duplicate User end after the lists of users and groups are read again (UX hunt r53). Before, the dialog closed first, and a press on a group in the next moment sent the old group version and got `409` for your own change.
- The refusal line of a user write names only the fields that the user version covers (UX hunt r53). Before, the line could name "groups" next to the real change, although a group member change does not move the version of a user.
- `POST /_/api/admin/groups/:id/members` and `DELETE /_/api/admin/groups/:id/members/:user_id` read the group back in the same transaction as the write (UX hunt r53). Before, a failed read after the commit answered `500` for a change that was saved. Now a failed read ends the transaction, so nothing is saved, and the answer `500` is true.
- Stop Run of a run that has already ended answers `409` with the sentence "The run already ended, so nothing was stopped." (UX hunt r53). Before, the sentence named the internal run number: "Run 29 of rule 'r1' is not running". Both interfaces show it as it is.
- The review of Credentials & mode no longer says that "every object is already readable by anyone" while IAM users exist (UX hunt r53). With IAM users, a request with no key is refused, so a public prefix is not redundant and the note does not appear. Without IAM users, the note now reads "With authentication off and no IAM user, …". `config lint` cannot see the IAM users of a running proxy, so it keeps the note with this condition in its text.
- In the new interface, the sentence under the ticks of Edit Provider names the same fields as the tick lines (UX hunt r53). Before, a tick for the client ID or for a network setting had no name in the sentence. A network setting of a provider now has a plain name: "allow http:// and private addresses" and "CA certificate file", never the internal key `allow_local`. One list of provider field names serves the ticks, the sentence and the one-click write lines.
- In the new interface, Add Members of a group closes with "This user no longer exists." when another admin deleted the chosen user (UX hunt r53). Before, the dialog stayed open with a generic line that did not name the user, and every press sent the same request and got `404` again. The group page now stays open and reads the users again. `PUT /_/api/admin/groups/:id` with `add_member_ids` answers `404` with `entity: "user"` for a user that does not exist; before, the `404` named no entity.
- In the new interface, Pause, Resume and Stop Run of a replication or lifecycle rule close their dialog with a message when the proxy answers `409` (UX hunt r52). Before, when another admin had already stopped the run, the dialog of Stop Run stayed open with the raw server line, and every press sent the same run id again. Now the dialog closes, the message names the refusal, and the rows read again.
- The Copy and Move dialog of the classic interface no longer requests `GET /_/api/admin/buckets` for a user who is not an administrator (UX hunt r52). Before, the request got `403` and Chromium logged it as a console error. The dialog lists the buckets that the user can list.
- The "Changed by Another Admin" ticks and the refusal lines of the new interface write a field name in plain lowercase text inside a sentence (UX hunt r52). Before, a tick of Event Delivery read "Turn On with their Which objects prefix". It now reads "Turn On with their object filter prefix". The dialog text of an events change reads "new events of kind object created for objects in nb2/other/", and keeps the case of the bucket and prefix.
- `POST /_/api/admin/config/setup/validate` answers `200` when every refusal is a tick that the apply asks for: the open-access tick, encryption downgrades, or storage rows that `storage_confirm_all` confirms (UX hunt r51). The body is the same as before: `applied: false`, the `error` sentence and the `open_access`, `encryption_downgrades` or `storage_changes` fields with their tokens. Before, this dry run answered `422`, so the browser console of the Setup Wizard showed a failed request each time the Review step asked for the tick. Every other refusal of the dry run keeps its status, and `POST /_/api/admin/config/setup` still refuses with `422` until the tick comes. The Setup Wizard of both interfaces now asks for the tick of the Review before Save and Start sends its request, so the apply carries the token in its first request.
- **Breaking:** `PATCH /_/api/admin/users` (enable or disable many users) takes each user with the version that the client read: the body is `{"users": [{"id": .., "version": ".."}], "enabled": bool}`, and `user_ids` is refused with `400`. When another admin changed one of the users after the read, the proxy changes no user and answers `409` with `error: "stale_version"`, and the message names each such user. The answer also carries `users`, the new version of each user that changed, so a client can send the inverse request. Before, a batch disable wrote over any change of another admin: for example, it disabled a user whose rules another admin had just widened, with no notice.
- **Breaking:** the version of a group covers its members (UX hunt r53). The version moves when a user joins the group or leaves it: an admin member change, a user delete, a sign-in through an identity provider that adds a mapped group, a mapping sync, a config sync and a restore. Every write on a group with an older `If-Match` (a delete, an update, a member change, a clone) gets `409` with `error: "stale_version"`, and nothing changes. Before, admin A opened "Delete Group g2?" with the text "The group has no members", admin B added a user to g2, and A's delete with the old version succeeded: the new member lost the rules of the group at once, with no notice. The same happened when B removed the only member. Two member changes on one read now refuse each other: send the version of the first answer with the second request. The version of a user does not change. Both interfaces now name the change in the refusal, for example "Another admin changed the group g2 (members: dana joined)". The Delete dialog then shows the stored members, and a second press deletes. The description field of a group in the new interface keeps the typed text after such a refusal, and the next Enter saves it. An Undo or a Retry of a member change sends the version of the last answer. In the new interface, Edit Permission Rule of a group then asks a tick: "Save the rule for the new member set (dana joined)". A rule saved with no tick would go to members that you did not see. When Add Permission Rule, Remove Rule or its Undo is refused because the members changed, the banner names the change, and Reload and Apply saves the rule for the new member set. In the classic interface, the banner of a refused save or delete of a group, a user or a sign-in provider names what changed, for example "Another admin changed the group g2 (members: dana joined) after you opened it, so nothing was saved".
- **Breaking:** `POST /_/api/admin/groups/:id/members` and `DELETE /_/api/admin/groups/:id/members/:user_id` need the version of the group in `If-Match`, as `PUT /_/api/admin/groups/:id` does. A request without it gets `428`, and a stale version gets `409` with `error: "stale_version"`. Both answer `200` with the group and its new version. Before, the add answered `200` with no body, and the remove answered `204`. Send `If-Match: *` to write over any version.
- **Breaking:** `POST /_/api/admin/users/:id/clone` and `POST /_/api/admin/groups/:id/clone` need the version of the source row in `If-Match`. A request without it gets `428`, and a stale version gets `409` with `error: "stale_version"`. A user clone that copies memberships sends `groups`, every group of the source with the version that the client read; `copy_group_memberships` is removed, and a clone without `groups` joins no group. A group clone that copies members sends `copy_members: true`, and the version in `If-Match` covers the members. With `If-Match: *`, the copy gets the stored members, also members that the client did not see. When another admin changed the source, one of its groups, or its group memberships after the read, the proxy creates nothing and the message names what changed. Before, a clone copied the stored rules and memberships of the moment of the request: a copy of dana could join Engineering with the admin rules that another admin had just given the group, and nobody saw it.
- **Breaking:** an external authentication provider name and a backend name follow one rule: 1 to 64 characters, each a letter, a digit, a dot, a dash or an underscore, and not `.` or `..` (UX hunt r48). Before, the admin API and both interfaces took any provider name, for example an empty one (the sign-in link was then `/oauth/authorize/`), one with spaces, or `corp:okta`, which clashed with the `provider:user` form in the sessions list. A backend name had no length limit. Now the admin API (create and rename), the YAML file, a section or document PUT, `config apply` and `config lint`, and a backup restore refuse such a name with `400`, and the message names the field (for example `access.auth_providers[0].name: The authentication provider name "corp:okta" can contain only letters, digits, dots (.), dashes (-) and underscores (_).`). Both interfaces check the name at the field before a save and show the refusal of the server at the field. A config file that holds such a name does not load. Two backends whose names give the same `DGP_BACKEND_<NAME>_*` variables are refused too, because the variable name is the backend name in capitals with `_` for each `-` and `.`: for example, `hetzner-fsn1` and `Hetzner.FSN1` both read `DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY`. A config with such a pair does not load, and the admin API refuses the second name with `409`. A config DB that holds such a provider name stops the boot with a message that names the provider. An instance does not merge a synced copy that holds one. Until the provider is renamed on that peer, the node serves its local IAM database only; when that database holds IAM users, the node stays unready. Before you upgrade, rename every such provider and backend with the release that you run now. The new backend form no longer trims the name: a space is refused.
- **Breaking for admin API clients and `config apply`:** a configuration change that gives S3 requests with no key more access now needs a confirmation. Three changes do this. Open access takes effect: for example, you remove the bootstrap credentials while `authentication: none` is set, or a declarative document removes the last IAM user. A bucket gets a new public prefix, also through the public bucket of the Setup Wizard. An `allow-anonymous` request rule changes. The proxy refuses such a change with `422` (`409` for the removal of the bootstrap credentials) and the field `open_access`, which names the effect and a token. To confirm the change, send the token in the header `x-dgp-confirm-open-access`, or run `config apply --confirm-open-access <token>`. Both interfaces show one tick that names the effect, for example "Anyone who can reach this proxy can read, write and delete every object, and create and delete buckets. No key is needed", and Apply waits for the tick. Review & apply, the YAML import dialogs, a backup restore, the Setup Wizard and Remove Credentials all ask. While `authentication: none` is set, an IAM write that removes every IAM user also asks (`409`, token `open`): the deletion of the last user, a full-IAM import with no users, and an IAM-only restore with no users. A configuration sync from another instance cannot be refused, so it asks nothing. Before, Review & apply showed one line of information and asked for no tick. A switch to open access while the bootstrap credentials still sign changes nothing, so it asks for no tick. When IAM users exist, the tick says that the last user delete opens every bucket. The proxy cannot compute what a request rule lets through, so every change of the rules that can let a request with no key through asks. While open access is in effect and no rule refuses a request, a rule change asks nothing, because every request already passes. S3 authentication does not change. A storage-change row that moves a bucket with a public prefix now says that requests with no key then read the objects at the new place (field `public_buckets`).
- In the new interface, Edit Connection of a backend no longer overwrites a change that another admin made after you opened it (UX hunt r49). Before, Save read the storage settings again and wrote your connection on top of them, so a change by the other admin to the same backend was lost with no message. Now the save sends the version that the dialog opened with. When the proxy refuses it, the dialog keeps your values, keeps every field that only the other admin changed, and asks for a tick on each field that you both changed.
- In the new interface, Edit Rule of Request Rules and Edit Permission Rule of a user or a group keep your draft when another admin changed the same rule (UX hunt r49). Before, the page offered "Reload and Apply", which dropped the draft of the dialog. Now these dialogs merge as the other row dialogs do: the rule stays at the place that the proxy holds, and a field that you both changed needs a tick. A Request Rules edit is sent only while its effect on the stored rules is the one that the dialog shows.
- When the new read after a refused save fails, the Edit Provider, Edit Rule and Rename Group dialogs of the new interface keep Save off and show Read Again (UX hunt r49). Before, Save stayed on. A refused save of these dialogs no longer retries by itself: the dialog says what changed, and you save again.
- After a refused save, a dialog of the new interface shows the values that the next save writes (UX hunt r49). Before, a field that only the other admin changed kept your old value on screen while the save wrote the value of the other admin.
- In the new interface, two edits of one rule need a tick (UX hunt r49). A permission rule (effect, actions, resources and conditions) and a mapping rule (provider, match and group) now merge as one unit: when you and another admin each changed something in the same rule, the save waits for a tick, and a rule that only the other admin changed keeps their version whole. Before, the two edits merged field by field into a rule that neither admin chose. The same tick now joins fields of other rows that work together: the events and objects of an event destination with its receiver (type, URL, channel, bot token, on/off), the issuer, client and network settings of a sign-in provider with its on/off switch, the endpoint of a backend with its keys, and the conflict policy of a replication rule with its scope.
- In the new interface, Enable and Disable of a user or a sign-in provider no longer write over a change that another admin made after the page showed the row (UX hunt r49). Before, these one-click writes sent no row version, so a provider could go on with an issuer that another admin saved a moment before, with no message. Now the write sends the version of the row on the page. When the proxy refuses it, the page shows the stored row, names the fields that changed, and sends nothing until you press again.
- In the new interface, the receiver of an event destination (type, URL, channel, bot token and headers) merges as one unit (UX hunt r49). Before, a new URL from one admin and a new authorization header from another admin merged with no tick, so a secret could go to a receiver that its admin did not choose.
- After a refused save, a dialog of the new interface no longer says "You both changed" for a secret that the proxy cannot show, such as the secret access key of a backend (UX hunt r49). The line now says that the proxy cannot show if another admin changed it, and the tick stays.
- A mapping rule of the classic interface whose regular expression does not compile shows "This is not a valid regular expression." under its pattern field (UX hunt r49). Before, the sentence was a toast.
- A dialog of the new interface that a stale save refused keeps your draft and loses no change of the other admin (UX hunt r48). Before, when another admin changed a destination of Event Delivery after you opened Edit Destination, the first Save said that the settings changed, and every later Save said "The destination changed or was removed in the meantime" although it still existed. Only Cancel and a new open helped, and your draft was lost. Now the dialog takes the stored row as its base and keeps your draft. A field that only the other admin changed keeps their value, and a field that only you changed is yours. A field that both of you changed, to different values, is named in the dialog and needs a tick ("Replace …") before Save is possible. A secret (URL, bot token, a header value) that the other admin changed is named as "a secret" with no value: the proxy shows only the fingerprint change, and a secret that you typed over it needs the same tick. A tick holds only for the value that it was given against: when a third admin changes that field again before your next Save, the field is named again and needs a new tick. The next Save sends the version of the read that the dialog shows, never a version of a later page read. When the read after a refused save fails, Save waits, and Read Again reads the row again and keeps your draft. The Replication and Lifecycle rule dialogs do the same, and the note of what a save does describes the row that the save writes, with the change of the other admin in it. The scope of a rule or a destination merges as one unit: the bucket, prefix and filters of a lifecycle rule, the source and filters of a replication rule, the destination of a replication rule, and the objects that an event destination selects. When each admin changed a part of one scope, the dialog needs a tick, so a save never runs a rule on a scope that no admin chose. The same is true when one admin changes what a rule deletes (the action and its parts, the expiry, Delete on Destination, or the switch that turns the rule on) and the other admin changes its scope or destination: the dialog names both and needs a tick on each. A save or Read Again that ends after you close the dialog, go Back or leave the page no longer opens the dialog again, closes a dialog that you opened since, or moves you to another page. Two presses of Save in one frame send one save. This applies to every dialog of the new interface that edits a replication or lifecycle rule, an event destination, a request rule, an external sign-in provider or mapping rule, a group name, a permission rule or a backend connection.
- The Edit Provider, Edit Rule and Rename Group dialogs of the new interface merge your change with a change of another admin (UX hunt r48). Before, a stale save said "Close the dialog and open it again" and your edit was lost, even when the other admin had changed another field. Now the page reads the row again and sends only the fields that you changed, with the new version. When both of you changed one field, the dialog keeps your draft, names the field and needs a tick before it replaces the other value. A client secret that you type is a replacement the page cannot compare, so it needs the tick when the provider changed in the meantime. A tick holds only for the value that it was given against: when the field changes again before the save (also between the first try and the automatic second try), the field needs a new tick. The match type, claim name and value of a mapping rule merge as one condition, so a save never stores a mix of the condition of each admin.
- A mapping rule whose regular expression does not compile shows "This is not a valid regular expression" in both interfaces (UX hunt r48). Before, the new interface showed the server text with the internal name `email_regex` and the pattern. The sentence now stands at the Value field of the dialog.
- In the new interface, Enter no longer runs the "Apply the Change?" dialog that asks for a tick (UX hunt r47). Before, after you ticked the box, Enter applied the change. Now only a press on Apply Change does, as in the classic interface. The Dialog component has a `ticks` setting for this, as it has for a destructive action.
- A conflict line of the classic Event delivery page says what differs in the headers (UX hunt r47). Before, when another tab and your draft both set the header X-Alpha, the line read "on the server now X-Alpha, your value X-Alpha". It now reads, for example, "Headers: value changed: X-Alpha", and names headers only, never their values.
- The Bucket and Object key pattern fields of a classic request rule take their accessible names from their visible labels (UX hunt r47). Before, a screen reader read them as "any bucket" and "any key", the placeholders.
- A status chip of the new Dashboard stays inside its card (UX hunt r47). Before, at 360 px a chip with a long backend name was 26 px wider than the room in its card, because its padding and border came on top of its maximum width. The name still cuts with an ellipsis and the state word stays whole. A chip is now 32 px high (44 px on a touch screen), the sizes its stylesheet already named; before, it was 10 px taller.
- On a phone, the classic Users and Groups editor scrolls again (UX hunt r47). Before, at 360 px the editor and its Save button could not be reached with the mouse wheel or a touch swipe, because an inline style on the split kept it from scrolling. The overflow rule now lives in the stylesheet only, so every master-detail page scrolls on a phone. The e2e check scrolls the editor with the wheel and expects Save in the window.
- The level column of System Logs in the new interface has one fixed width (UX hunt r46). Before, a WARN or ERROR line carried an icon, so its time started 8 to 12 px to the right of an INFO line and the times did not line up. An e2e check compares the time column of INFO, WARN, ERROR and DEBUG lines.
- Every field of a classic rule drawer has its own accessible name (UX hunt r46). Before, a screen reader read the Include and Exclude lists of a Replication or Lifecycle rule as an unnamed text box (only the placeholder was left), and read the Source and the Destination of a Replication rule both as "Bucket" and "Prefix". The fields are now "Include", "Exclude", "Source bucket", "Destination prefix" and so on, and "Source IPs" of a request rule. A source guard fails when a text area has no name; a component test fails when a rule form has an unnamed field or two fields with one name.
- A conflict line of a classic settings page starts with the title of that page (UX hunt r46). Before, the Credentials page said "Access · Access key ID: …" where the sidebar and the page say "Credentials & mode", and the System page said "System settings". One map (`PAGE_TITLES`) now feeds the sidebar and every section editor: Credentials & mode, System, Event delivery, Replication and Lifecycle. A source guard and the type of `flatSpec` make a section editor name its page through the map.
- A conflict line of a classic settings page shows a nested value in plain words (UX hunt r46). Before, two tabs that edited the source IPs of one request rule showed the JSON of the whole `match` object (`{"source_ip_list":[…]}`) under the name "Match". One formatter now serves every section editor: an object reads as "Source IPs: 203.0.113.50", a flag as yes or no, and the section is called "When a request matches", as the rule editor calls it. This covers request rules, replication and lifecycle rules, and TLS. A header line of Event delivery names the headers and never their values.
- On a phone, the classic Users and Groups editor gets the height of the page (UX hunt r46). Before, at 360 px the list kept up to 45% of the window and the editor scrolled in its own box of 84 px at a window height of 640 px (172 px at 800). Now the list shrinks to a quarter of the window while a row is open, and the editor grows with its content inside one scroll area. The wide layout does not change. An e2e check covers both pages at 360×640, 360×800 and 1280×800.
- A backend chip of the new Dashboard keeps its state word whole (UX hunt r46). Before, at 360 px a backend with a long name squeezed "Reachable" into a one-letter column that broke inside the word and ran out of the pill. The state word of a status chip now stays on one line and the name shrinks with an ellipsis and a title. An e2e check covers a 59-character name at 360 px.
- A chip or tag never breaks inside a word in the classic interface (UX hunt r45). Before, at 360 px the section chip in the title of the review dialog broke inside its word ("storag|e") and sat clipped against the close button. A code chip now wraps as a whole or shrinks with an ellipsis and a title, and the dialog title wraps. The same rule covers every AntD tag and the status chips of the new interface. A lint rule makes a screen use `CodeChip` for code text.
- Every radio group and table of the classic interface has an accessible name (UX hunt r45). Before, a screen reader read the IAM mode and S3 authentication mode groups of Credentials, the log level group of System, and the tables of Replication, Lifecycle, Jobs and the Event log with no name; 10 more radio groups (Setup Wizard, Backends, Bucket, Request rule, Slack, Trace, Restore) had none either. Two source guards fail when a screen adds an unnamed radio group or uses the AntD Table directly.
- A conflict line of a classic settings page names the field as the page does (UX hunt r45). Before, the System page said "Cache size mb" where the page says "Reference cache size (MiB)". One label map now feeds both the page and the merge lines for System, Credentials, Event delivery, Replication and Lifecycle, so a field cannot have two names. The same holds for the "Not applied" lines.
- The tab list of a classic Lifecycle or Replication rule drawer (Definition, Runs, Failures, Preview, Verify) has the accessible name "Rule details" (UX hunt r44). All classic tab lists now go through one component that sets the name, and a source guard fails when a screen uses the AntD Tabs directly.
- In the classic Jobs and Rules lists on a phone, the text of a half-width card cell wraps inside its cell (UX hunt r44). Before, at 360 px the long "Started by" text of a run that the proxy started for a quota check ran under the "Started … took" text.
- An administrator who signs in inside the Settings sign-in screen (no page reload) gets the whole admin session at once (UX hunt r44). Before, the new interface kept the answer of the open-access browser session, so "Save and Start" in the Setup Wizard opened no tick dialog and showed the raw refusal "Backend 'default' now points to another place" in red, until a reload. Every sign-in request now tells the app that an admin session exists, and the tick dialog is always mounted. The prompt "Session Expired" and every other part of the page that needs the admin session work at once too.
- Review & apply in a classic settings page merges your edits onto the settings that the proxy holds now (stale-edit merge fix, UX hunt r44). Before, when another tab or admin changed the section after you opened the page, "Review my edits against the new version" sent your old copy, and it put back a value that the other admin changed, for example a bucket quota. Now each review reads the section first. A value that only the other side changed is kept. A value that both sides changed is listed, and Apply waits until you tick "Overwrite N values that changed on the server"; "Use the server values" keeps their values and your other edits. A bucket or rule that only the server added stays. The list of admission blocks is never merged into an order that neither side chose, because the first block that matches decides: when only one side changed the list, that list is used; when both sides changed it, Apply keeps your list only after the tick, and the review names each server change that it undoes (a block added, removed or moved; the name is the identity, so a rename counts as a remove and an add). "Use the server values" then takes the server list and names each change of yours that it leaves out, so you can make it again. An edit that you type while the review reads the section is merged too. The rule holds for the Buckets, Admission, Access, System, Event Delivery, replication and lifecycle pages, and every one-shot storage write sends the version of the read that it was built on. In the new interface, the TLS dialog sends only the fields that you changed.
- A status line in the new interface wraps, so a long error from the proxy stays on screen (UX hunt r43). Before, the refusal of "Save and Start" in the Setup Wizard was one line that scrolled sideways, and the fix ("create an empty file named .dg-root") was off screen. The rule is in the component kit, so it holds for every status text outside a table cell. Step 2 of both wizards now says that an existing empty data directory must hold an empty file named `.dg-root`.
- When the Setup Wizard ends open access, the browser drops the open-access identity (UX hunt r43). It signs with the new admin keys, or holds no keys when the environment sets them. Before, the Dashboard showed "Storage Savings did not load: the access key or the secret key is wrong". The wizard also no longer shows "This proxy is already configured" in place of its own result after the new keys take effect.
- In the new interface, "Sign In to See Objects" names the credential that the sign-in screen asks for (UX hunt r43). With the bootstrap keys it says "Sign in with the admin password"; it says "access key" only in IAM mode.
- Review & apply in a classic rules page shows the fields of a rule that you never saw with no red "-" sign and in the muted colour (UX hunt r43). They are a change on the server, not a removal that you staged.
- Review & apply in a classic rules page no longer says that you removed a rule that you never saw (UX hunt r42). When another admin adds a rule after you opened the page, the review lists it as "changed on the server since you opened this page", not "removed". The conflict dialog at apply time does not change.
- The filter preview of a classic lifecycle rule no longer calls every object under the prefix a "candidate" (UX hunt r42). The preview checks the include and exclude globs only; it cannot check the age, because a rule that is not saved has no age walk. It now says "match the filters" and adds: "This preview checks the globs only, not the age. The rule applies its age when it runs." The Preview tab of the saved rule counts the objects that are old enough.
- A link to another doc in the docs viewer is a real link in both interfaces (UX hunt r42). Ctrl+click, middle-click and Copy link address now give the address of that doc, for example `/_/docs/reference-authentication#section`. Before, the link address was `#` and Ctrl+click opened no tab. A plain click still opens the doc in place.
- In the object list of the new interface, the row that takes the keyboard focus (with Tab, or a click) is the row under the cursor (UX hunt r41). Before, after Tab to a row the Down arrow jumped to the first row, and Space did nothing.
- The Uploads list of the new interface no longer counts an empty dropped folder as "refused" (UX hunt r41). The summary says, for example, "5 files uploaded, 1 empty folder not uploaded".
- The Undo toast of a delete in the new interface now stays for the whole 30 seconds of the delete delay, so its countdown is true (UX hunt r41). Before, the toast ended after 10 seconds while it still showed the countdown. When you close the toast, Ctrl+Z (Cmd+Z on a Mac) still undoes the delete until the job runs, and the rows come back with no reload.
- The classic Details pane says "No preview for this file" for a PDF or a binary file, with the sentence of the new interface (UX hunt r41). Before, it showed nothing.
- A backend that holds no bucket shows "No Buckets Yet" with the New Bucket button in the Buckets list of the new interface (UX hunt r41). Before, it said "No Buckets Match" and offered to clear a filter that you had not set.
- The result toast of a delete in the new interface no longer replaces the Undo toast of another delete that still waits (UX hunt r40). The result of the first job now waits until no other Undo window is open, and a result that only repeats "N objects deleted" is not shown again. Each Undo stays until its own job runs or you undo it.
- A refused upload name now says "An object with this name already exists, so this file was not uploaded", in both interfaces (UX hunt r40). Before, the classic row said that the object "appeared during the upload", which is wrong when an account that may only write uploads a name that was there before. The classic row keeps its Replace Existing button.
- Both interfaces refuse a file above the preview limit with one sentence, for example "Previews show images up to 10 MiB. Download the file to see it" (UX hunt r40). Before, the classic modal used other words and showed the limit as "10.0 MiB".
- The "Nothing restored" dialog of the classic interface has a Close button and no longer reloads the page (UX hunt r40).
- A dropped folder with no file in it is now named in both interfaces: "1 empty folder was not uploaded, because S3 stores no empty folders: <path>" (UX hunt r40). The new interface also keeps each empty folder as a row in the Uploads list. The proxy makes no folder marker object.
- The classic Audit Log has the Class filter (All, Records, Traffic) of the new interface (UX hunt r40).
- An account with only the `read` action can list in both interfaces (UX hunt r39). The proxy already listed for `read`; the file browser said "You cannot list this folder" and turned off Search Bucket. A Deny of `read` still hides no name, and `write` and `delete` do not follow from `read`.
- The Undo of a delete in the new interface stays while the pointer is on the toast or the keyboard focus is in it (UX hunt r39). The delete job now waits 30 seconds (`delay_secs: 30`, before 10). The toast ends after 10 seconds, and hover or focus keeps it until the job runs. The Keyboard Shortcuts dialog lists Ctrl+Z (Cmd+Z) as Undo.
- In the Event Log of the new interface, the Destinations dialog says "Retrying" for a destination that failed while the event still has retries, and "Failed" only after the retries are used up (UX hunt r39).
- The "Nothing Restored" dialog of the new interface has a Close button and no longer reloads the page (UX hunt r39).
- In the object list of the new interface, Space checks or unchecks the row under the cursor, and Shift with the Up or Down arrow extends the checked rows (UX hunt r39). The Up and Down arrows keep moving the cursor while rows are checked. The Keyboard Shortcuts dialog lists both keys.
- An upload row shows "0%" from the start of the upload, in both interfaces (UX hunt r39). Before, a large file showed "Waiting" until its first part ended.
- The classic file preview shows images up to 10 MiB, as the new interface does (UX hunt r39). A larger image says "File too large for preview" and offers Download. The limit stays because the proxy rebuilds a delta object in full to serve it.
- The Event Log of the new interface now shows the next-try, delivered or checked time of a row below 900 px (UX hunt r38). Before, the time was only in the Occurred column, which a narrow window hides. A row with deliveries has a **Destinations** button: its dialog lists each destination with its status, its attempts, the next try and its error, as the classic interface does.
- The classic Event Log shows "next try due now" when the time of the next try has passed (UX hunt r38). Before, it showed "next try 12s ago".
- The help text of the Verify button in Compression Health now says what the chip shows (UX hunt r38). A minus sign (for example −79.8%) means that the folder is smaller with DeltaGlider. A plus sign means that it would be smaller without DeltaGlider. Before, the text called a saving "positive".
- The classic Compression Health page no longer shows the "cached" chip on a scan that you started (UX hunt r38).
- A restore that restored nothing no longer says that the page reloads to show the restored state (UX hunt r38). This holds for both interfaces.
- The Add Destination dialog of the new interface changes the default name when you change the type, for example from `webhook` to `slack`, as long as you did not edit the name (UX hunt r38). The answer to Send Test Event now starts with "Destination <name>", so the name keeps its case.
- The footer of the Buckets list in the new interface no longer counts a name with settings and no bucket as a bucket (UX hunt r38). It says, for example, "2 buckets · 1 name has settings and no bucket", as the classic interface does.
- The classic Inspector says "Not supported" in its Tags section, as the new interface does (UX hunt r38). Before, it said "No tags available", which reads as "none set".
- An expired presigned link now answers as S3 does: `403 AccessDenied` with the message "Request has expired", and the fields `Expires` and `ServerTime` (UX hunt r38). Before, the message was "Access Denied". The audit log row of such a request now has the reason `expired_presigned` ("Presigned link expired"), and no longer `invalid_presigned`; the metric `deltaglider_auth_failures_total` has the same new `reason` value. Which requests the proxy accepts does not change.
- A lifecycle run that stops on a throttled backend now has the same note as a replication run: "run aborted: backend throttled (1 SlowDown rejection); …", with the number of objects after the throttled one on its page that the run did not try, and "the rule tries again at its next run" (UX hunt r38). The stop and retry behavior does not change.
- The note of a replication run that stops on a throttled backend now says "1 SlowDown rejection" (and no longer "1 SlowDown rejections"). It no longer says "resuming from cursor after backoff": the run ends as Failed, and the rule tries again at its next run (UX hunt r38).
- An event that no destination selected now shows "Not sent", and no longer "Delivered" (UX hunt r37). The event outbox answer has the new status `not_sent`, the new count `not_sent` (the `delivered` count no longer includes these events), and the filter `status=not_sent`. Which events go to which destination does not change.
- The Credentials page of the new interface says that the bootstrap key signs as the IAM user that carries its key ID, for example `legacy-admin`. Before, it said that the key signs nothing while IAM users exist (UX hunt r37).
- A running rule run now shows its newest failed object in the Replication and Jobs pages of the new interface, as "Latest failure: …" (UX hunt r37). `GET /_/api/admin/jobs/runs` fills `last_error` of a running rule run with this text.
- The result of a backup restore that restored nothing is titled "Nothing Restored", and no longer "Backup Restored" (UX hunt r37).
- The error for an `http://` or private issuer address now points to the **Allow http:// and private addresses** switch of the same form (UX hunt r37).
- The classic bucket row of a name with stored settings and no bucket shows no default backend, as the new interface does (UX hunt r37).
- An admin page no longer retries a request that failed with `config_db_busy` or `config_db_locked`, so the line "The config database is busy" shows after the first wait of the request and not after the retries (UX hunt r37).
- The SSO how-to now says that a first sign-in that no mapping rule matches is refused and creates no user, unless `provision_unmapped` is `true` (UX hunt r37).
- The Delete Bucket dialog of both interfaces now says that the settings of the bucket stay, and lists the ones that matter: quota, route, alias, compression, replication target and own encryption (UX hunt r36). When the bucket allows public access, the dialog says that a new bucket with this name is public at once. The classic Buckets list says how many settings stay for a name with no bucket. The delete itself does not change.
- A name with stored settings and no bucket no longer shows an Encryption group on the bucket page of the new interface (UX hunt r36). Before, it said that the proxy could not tell how the bucket is encrypted.
- The restore choice for the settings of this node now names all four settings: listen address, TLS, thread count and config sync bucket (UX hunt r36). The restore dialogs and the how-to page use the same words.
- A restore of a backup with a config section that this proxy does not know now answers `400` in plain words, and names the version of the backup and the version of this proxy (UX hunt r36). Before, the text said "secret hydration".
- The answer of a restore now has `restored`, with `config`, `secrets` and `users` as `true` or `false` (UX hunt r36). The result dialog names only the parts that the restore applied, and says when the backup has no secrets file or no users section. Before, a zip with no `iam.json` showed "0 users imported", and "Users and groups only" with such a zip showed a success.
- A page that waits for the proxy for more than 2 seconds, for example while another process locks the config database, now shows the line "Still waiting for the proxy…" with the spinner (UX hunt r36).
- A backup restore now keeps the bind settings of the node that restores (UX hunt r35). Before, a restore of a backup that another node made also replaced `listen_addr`, and the node then failed to start with "Address already in use". A restore of the configuration now keeps the listen address, the TLS settings, the blocking thread count and the config sync bucket of this node, and its result lists each kept setting with the value that the backup had. The query parameter `node_settings=backup` (and the radio choice "Take the listen address and TLS settings of the backup" in both restore dialogs) applies the values of the backup instead. The restart sentences now name the setting in words, for example "Listen address changed to 127.0.0.1:9001 — restart required", and no longer "Listen_addr".
- The result of a restore with the admin password now says "The admin password is now the password of the backup." (UX hunt r35). It is the `bootstrap_password` field of the answer, which until now held only the reason for a kept password.
- The classic Users list shows the name of a preset, for example "Read only", and the word "Disabled" for a disabled user, as the new interface does. The Delete Group dialog of the classic interface says "Its N members lose the rules of this group." (UX hunt r35). A running job with no object done shows "0 of 40 objects so far" and no longer "0 of 40 objects so far: No object counted".
- An admin request that finds the config database locked by another process now answers `503` with the code `config_db_busy` and a plain reason, and no longer `500` (UX hunt r35).
- `/_/ready` now gives each backend its own answer (UX hunt r34). Before, one backend that did not answer made the live probe of the whole node time out: the healthy backend showed `timeout` too, and the node answered `503` about one second in 31. The health loop now keeps a verdict fresh while the recheck of its backend runs, and the live probe asks each backend under its own deadline. One gated backend with a healthy one leaves the node ready, and a backend with no verdict yet shows `checking`.
- A lifecycle move that finds its objects at the destination already (the state after a stopped run) now counts them as affected, with their bytes (UX hunt r34). Before, a run that removed 85 source objects showed `objects_moved 85` and `objects_processed 0`: the next interface hid it as an empty run and the classic interface said "nothing moved". The "hide empty runs" filter and retention also keep a rule run with moved or copied objects. A run that was stored before this change keeps its old counts.
- A request rule that refuses requests now needs a match condition in both interfaces (UX hunt r34). A `deny` or `reject` rule that was saved with only a name refused every S3 request without a warning. To refuse every request on purpose, use the key pattern `**`. The admin API is unchanged: an explicit empty `match` still matches every request.
- `GET /_/api/admin/jobs/bucket/<bucket>` and `GET /_/api/admin/usage/<bucket>` now answer `503` with a plain reason for a bucket on a backend that refuses the credentials of the proxy (UX hunt r34). Before, they answered `500`.
- The list row of a running job in the classic interface no longer shows the retry note of an earlier stop, as the new interface already did (UX hunt r34).
- The note of a job that waits to try again now says "the job runs again where it stopped", and the new interface shows it once, in the Status row (UX hunt r34). A job with failed objects no longer has the extra note "N object(s) failed — the job's failures list names them": the counts and the failures list already say it.
- The Users list shows the name of a preset, for example "Read only", for a user whose rules equal that preset (UX hunt r34). The selection count of the file browser has a thousands separator ("4,007 selected"). The error page of a failed sign-in keeps a margin to the screen edges at 360 px.

- A copy or move job now retries an object when the backend does not answer (a `503 SlowDown`, a 5xx or a timeout), and no longer fails it at once. This holds for the read of the source, the check of the destination (also in the quota check of an overwrite) and the delete of the source of a move. The job keeps the object open and runs its page again, and it gives up on the object alone after 5 tries; the other objects of the page are copied. A move never deletes a source whose copy it did not confirm. When the delete of a source does not get an answer in 5 tries, the object shows as failed with the text "copied, but the source was not deleted", and the copy and the source stay. The same holds when a source cannot be read in 5 tries: the sources of the other objects of that page stay too, because a move deletes the sources of a page only when every copy of the page landed. A redone page counts a destination with the same bytes as its own copy only when this run of the proxy made that copy; after a restart the object is skipped and both copies stay.
- The counters of a job that a busy backend stopped and the proxy resumed now add up over every run (UX hunt r33). Before, a re-encrypt of 60 objects showed "21 processed, 39 skipped", and a cancelled migrate showed 4 copies after it made 15. A resumed run now counts an object that the run before already counted as done or skipped once only. A job of the kinds re-encrypt, backfill, migrate and delete has a test for this.
- The text of a delete job that a busy backend stopped now says "The backend was busy and did not answer in 5 tries.", as the other job kinds do (UX hunt r33). Before, it showed the S3 code "SlowDown: Please reduce your request rate.". The job now records the storage error, and one function of the interface turns it into plain words for every job kind.
- The note of a job in the new interface now wraps to the next line, and a running job no longer shows the "retry 5 of 5" note of an earlier stop (UX hunt r33). A note of several sentences keeps its final full stop; before, the last one was dropped. The list row of a completed job names its failed objects once.
- The System page and the Dashboard now show the state of the spool directory (UX hunt r33). When the proxy cannot write to this directory, `GET /_/api/admin/storage/status` answers the new state `spool_unusable` with the `path`, and both pages say "The spool directory cannot be written" in red. Before, they said "Disk space is healthy" while `/_/ready` answered `503`.
- A copy or move job that cannot read a source object now writes "could not read bucket/key: …" in its failure row, and not "head bucket/key: …" (UX hunt r33).
- The body of `/_/ready` now agrees with its status (UX hunt r33). When the live probe of the backend fails, no backend shows "healthy" in the same answer.
- A write to a bucket that a job holds now says how long the refusal lasts (UX hunt r32). The `503 SlowDown` text of the write gate was "temporarily read-only while a migration to another backend finishes — please retry shortly", but the gate lasts the whole job, and a large migration can take hours. It now reads "bucket 'b' is read-only until a migration to another backend ends, which can take hours for a large bucket. Reads still work. The progress is in the admin UI, under Storage > Jobs." The admin `409` of a bulk copy, move or delete into such a bucket has the same text. The migrate dialogs, the bucket page, the bucket chip and the browser banner of both interfaces no longer say "a short time" or "temporary", and they say where the progress is.
- A migrate or copy that a busy backend sent back to the queue now shows one true state in the Jobs list of the new interface (UX hunt r32). The row said "Waiting to start · Not started" and, in the next line, "Started 52s ago, running for 52s". It now says "Waiting to try again" with the cause, the retry count and the time of the next try ("The backend is busy. Retry 1 of 5, next try at 3:04 AM"), and its time line says "First started 52s ago". The classic list says "waiting to try again" for the same run.
- The Delete Rule dialog of the classic interface now says what the new interface says (UX hunt r32). Deleting a mapping rule removes no person and no group: a person who signed in before keeps signing in and keeps the group, because a rule only decides a first sign-in and only adds groups. A new person who matches only that rule cannot sign in for the first time, unless the provider lets in people that no rule matches. The classic text said that existing users could no longer sign in. A test now pins this behaviour.
- The Buckets list of the new interface now shows "Busy 3%" for a bucket that a job holds, as the classic list does (UX hunt r32).
- The note of a migrate that a busy backend stopped is now a plain sentence with a full stop, and it names the dialog option "Make the destination an exact mirror of the source" (UX hunt r32). Before, it ended without a full stop and held the API fragment `(API: "target": "mirror")`.
- The `503 SlowDown` text of a backend that is busy is now "The backend is busy. Try again later." (UX hunt r32). Before, a client and the failed upload row showed "Backend signalled transient pressure; please retry with backoff."
- The failure texts of jobs show the cause in plain words (UX hunt r32). "Rewrite_failed: could not read object metadata: Storage error: Backend throttled: head_object throttled (status=503): service error (the backend did not answer in 5 tries)" now reads "Could not read object metadata: the backend was busy and did not answer in 5 tries." A text with `dispatch failure` reads "the backend did not answer". Both interfaces use one function for this. The job row and its failure list keep the full text, and the proxy log now has a line with the full text for each failure that a maintenance job or a lifecycle run records.
- The Delete Rule dialog of an external authentication rule now names the rule in words, for example `Rule "email domain is x.io"`, and no longer the raw field and match type (UX hunt r32).

- An HTML error page from a reverse proxy no longer shows as markup (UX hunt r31). A reverse proxy in front of the proxy can answer an admin request or a ZIP download with an HTML body and the status 400, 403, 404, 500 or 503. Both interfaces now show one sentence for any HTML error body, the same one in every place, and the backup import does too. A `502` and a `504` keep their own sentence.
- Every dialog body ends in a full stop (UX hunt r31). One rule in the shared dialog code closes the last sentence of a paragraph, a note and a warning, in the new interface and in the classic one. A name, a label and a heading stay as they are.
- An upload to a backend that answers busy now says so (UX hunt r31). While the browser sends the request again after a `503` or `SlowDown`, the row says "The backend is busy. The upload tries again." instead of "Waiting" (new interface) or a row at 0 B (classic).
- The text of a key that a request rule refuses in a ZIP download or a bulk job is now one sentence, "a request rule refuses to read it", with the words of a `reject` rule after it when the rule has a message (UX hunt r31). Before, the text also began with the code `AccessDenied:` and ended with "Access Denied", and it named the key twice.
- The status of a failed event delivery now names the cause in plain words, for example "Connection refused." (UX hunt r31). Before, it showed the layers of the HTTP library ("error sending request: client error (Connect): tcp connect error: ... (os error 111)"). The proxy log keeps the full chain of the failure.
- **Breaking for admin API clients:** `POST /_/api/admin/recover-db` now takes the key as `config_db_key`, the name that both interfaces show ("Config DB key"); before, the field was `candidate_password`, and a request with the old name now gets a `400` that names the new one (UX hunt r30).
- A sign-in through an external provider now follows the provider row that is stored at that moment (UX hunt r30). The proxy checks the stored row when the sign-in starts and again before it creates the session: the row must be enabled, its settings must load, it must have a client ID, a client secret and an issuer URL, and the provider in memory must match it. Before, a row that changed outside the admin API (a row that another instance wrote, or a row of an earlier release) kept the provider in memory as it was until a restart, so a row with refused settings could still sign in. When the provider in memory does not match the row, the proxy refuses that sign-in and loads the providers again. The sign-in page now offers only a provider that can sign in, and the admin list of providers has the new field `sign_in_blocked`, which says why an enabled provider cannot sign in (for example "the client secret is not set"); both interfaces show it in the list and at the top of the provider form.
- Request rules apply to requests only (UX hunt r30). The reference now says that the deletes of a lifecycle rule and the mirror deletes of a replication rule are server actions, so a `deny` request rule does not stop them, and the lifecycle **Action** help says so too.
- **Breaking for OIDC providers:** the `extra_config` of a provider now accepts only the keys that have an effect: `allow_local`, `ca_cert_path`, `prompt`, `require_email_verified` and `provision_unmapped` (r28). Before, the proxy stored any other key and ignored it, so a key such as `allowed_domains` or a misspelled `allow_local` looked like a setting but did nothing. Now the admin API, declarative YAML (the config file at startup, `config apply`, a section change and `config lint`) and a backup restore refuse an unknown key, a value of the wrong type and a list in place of an object, and the message names the key. A provider that an earlier release stored with an unknown key still loads and shows the key, and both admin interfaces mark it, but the proxy refuses every sign-in through it until you save it with a valid `extra_config`; other providers and the bootstrap password are not affected. An edit that sends no `extra_config`, for example a disable, still works, and a save in the admin UI sends only the known keys and names the keys that it drops. The provider form now also shows the reason of a `400` refusal under its fields. To admit only some email domains, use a group mapping rule of type `email_domain`.
- **Breaking for admin API clients and config files:** every admin API request body, the query string of every admin API route that reads one, the `params` of a job start and every level of a config document refuse a field that the proxy does not know (UX hunt r29). The error names the field with its path, for example `The field "items[0].replac" is not known here.`. Before, the proxy dropped such a field: a copy job with a misspelled `no_overwrit` replaced an object at the destination, a delete job with a misspelled `delay_sec` started at once without its Undo time, a misspelled field of a replication or lifecycle rule kept its default value, and a backup restore with a misspelled `iam_mode=merge` in place of `iam=merge` replaced the IAM rows. A query parameter that such a route does not read answers `The query parameter "iam_mode" is not known here.`; a route that reads no query string still ignores one. The OAuth callback is the exception: the identity provider adds parameters of its own there. An admin API request with an optional body (clone a user or a group, rotate the keys of a user) that sends a body without `Content-Type: application/json` now answers `415`; before, the proxy acted as if no body was sent. One parse refuses the field for every body type, also for a type that names no rule of its own, so a new body type cannot drop a field. The section writes, the document apply and validate requests, `config lint` and the config file use the same parse. A config file with an unknown field at any level does not start until the field is fixed; run `config lint` before you upgrade.
- The audit log now shows the keys that a delete, copy or move job could not act on (UX hunt r29). A page of such a job in which the user's permissions or an admission rule refused keys writes, when the job saves that page, `maintenance_<kind>_refused` with `refused`, the number of refused keys, and `rules`, the admission rules with their counts, as the warning line of the log names them. A page that runs again after a stop counts its keys once. The end entry of every one-off job carries `processed`, `failed` and `skipped`. Before, the audit entries of a job that was partly refused showed no count, and only the log and the job's failure list showed the refusal.
- **Breaking for IAM documents:** IAM documents refuse unknown fields (UX hunt r28). A permission, a user, a group, an external provider and a mapping rule now refuse a field that the proxy does not know, in the admin API bodies, the declarative IAM document (`access.iam_users`, `access.iam_groups` and the other IAM lists, also in `declarative-iam-validate` and `config lint`), the config file and the `iam.json` of a backup restore. The error names the field. Before, a misspelled field such as `conditoins` was dropped, and the stored rule had no condition, so it granted more than its text. A condition on a key that the proxy does not set (any key except `aws:SourceIp`, `s3:prefix`, `s3:delimiter` and `s3:max-keys`, for example a misspelled `s3:prefx`) is now refused too. A rule of this kind that is already stored is contained: an `Allow` rule grants nothing, and a `Deny` rule applies without its condition. A config file with such a field does not start until the field is fixed. Backups and exports of this release and of earlier releases hold no such fields.
- The answer of an admission `deny` rule, and of a `reject` rule without a message, no longer names the rule (UX hunt r28). A `deny` answers `403 AccessDenied` with `Access Denied`, and a `reject` without a message answers `The request was refused`, with the same S3 code as before. The server log and the trace name the rule.
- A refused admin API body with an unknown field names the field once (`The field "foo" is not known here.`); before, it named it twice (`foo.foo`) (UX hunt r28).
- **Breaking for IAM rules:** `AbortMultipartUpload` now needs the `write` right on the upload's key, not `delete` (UX hunt r27). An abort removes only the parts of an upload that is not complete, and it never removes an object that is stored at the key. Before, a user with `read`, `list` and `write` could start a multipart upload but not cancel it: the abort answered `403`, the open upload stayed and counted toward that user's share of the open uploads until the idle time ended. A user with `delete` and no `write` on the key can no longer abort an upload; give it `write` on the key. The browse pages of both interfaces now send the abort themselves when you cancel an upload and read the answer. When the server refuses the abort, the row says that the parts that were sent stay on the server, where it said that no files were uploaded.
- An IAM user who is signed in can no longer take away its own admin rights (UX hunt r25). Before, the proxy refused a disable or delete of your own user, but it accepted an edit of your own rules, a group edit, a group delete or a change of group members that ended your admin rights, and the session then lost the admin pages. Now every change of users, groups, group members, group mapping rules and the mapping sync answers `409` `own_identity` ("You cannot remove the admin rights of <name>: you are signed in as this user") and changes nothing when the users and groups that it leaves would make you no admin for your next request. The check uses the same rule as the admin pages, so group rules, Deny rules and IP conditions count. A change made with the bootstrap password is not checked, and neither are a config apply, an IAM YAML import or a backup restore, which replace the IAM set as a whole.
- **Breaking for admin API clients and scripts:** a backup restore that changes where stored objects are served now needs the same confirmation as every other config write. The restore writes `config.yaml` and `secrets.json` as one config write and judges it as one change, so a row that only `secrets.json` makes (for example another access key ID of a backend) is listed too. Before, the restore applied such a change at once, and a change that `secrets.json` made was not checked. The restore now answers `422` with `storage_changes` and `storage_confirm_all` and changes nothing; send the same zip again with `X-DGP-Confirm-Storage-Change: <storage_confirm_all>`. A restore that a config check refused answered `500`; it now answers with the status of the check (`422` for a refused change) and the lists that the client can confirm. Both admin interfaces ask for the ticks under **Stored Objects Not Served** and send the restore again; a cancel restores nothing. Breaking for scripts: a restore onto another instance usually has a row (the data directory of a filesystem backend differs), so a script that posts a backup zip must handle the `422`. `scripts/restore-full-backup-zip.sh` prints the rows and the `all@<digest>` value and stops; run it again with `--confirm-storage-change all@<digest>` to confirm exactly those rows. `scripts/restart-local-with-prod-backup.sh` and `scripts/test-prod-config.sh` restore into a local throwaway instance, so they confirm the rows and print them. A restore that succeeds now lists its re-encrypt jobs and its configuration warnings in `warnings`, and both admin interfaces show them.
- When a step of a backup restore after the config write fails, the proxy puts the configuration back under the same lock as the check that the configuration did not change, and removes the conversion markers that the restore opened. It keeps the restored configuration, and queues its re-encrypt jobs, when another config write came in between or when the put-back would remove a key that a bucket now writes with; the error says that the configuration was not put back. The admin password goes back only when the live hash is still the one that the restore installed. A re-encrypt job is queued only for a bucket that the live configuration still encrypts with a proxy key.
- A config change now refuses a bucket key or an `alias` in `storage.buckets` that is not a valid bucket name (UX hunt r24). The section `PUT`, the dry run, **Import Settings**, the document apply, a backup restore and the start of the proxy use the same check as the S3 API, and the `400` message names the bucket and the rule that it breaks (for example uppercase letters or a space). Before, `Bad Name` passed the check, and the review said that the bucket maps to `bad name`. A config file that already holds such a key does not start until the key is fixed.
- The admin API reference now says that `PUT /_/api/admin/config/section/:name` keeps every map entry that the body leaves out, and that `null` removes an entry (for example `{"buckets": {"old-bucket": null}}`). A body that leaves out a bucket changes nothing, as the merge patch defines it.
- **Breaking for admin API clients:** a config change that moves a bucket to another backend now names it in the review, and the proxy applies it only with a confirmation (UX hunt r23). This covers a new or changed `backend` or `alias` route of a bucket, a backend that is removed, renamed or relocated, a backend whose access key ID changes, a new backend whose name sorts before a backend that stays, and a new `default_backend`, through every config write: a YAML import, a section write, the setup wizard and the backends routes. The refusal (`422`, or `409` on the backends routes) lists each change in `storage_changes` and gives one value `storage_confirm_all` (`all@<digest>`). Send the request again with `X-DGP-Confirm-Storage-Change: <token>,...` or `X-DGP-Confirm-Storage-Change: all@<digest>`; `config apply` has `--confirm-storage-change <TOKEN>`. Before, the change applied at once and the dialogs said that the objects stay readable, but the proxy then looked for them on the new backend and served none of them. Nothing is deleted or moved: to move the objects with a bucket, use the migrate job. Both interfaces list the changes under **Stored Objects Not Served** with a tick box for each one, and apply only after every box is ticked; the import dialogs show the ticks inline, and every other review asks for the ticks before it shows what the change does. **Default Backend** in the new interface now asks its plaintext question only when the change turns encryption off for the buckets with no route. A bucket encryption change that pins the bucket to the backend that holds it now, and `POST /_/api/admin/buckets`, confirm their own row only when no `alias` of the bucket becomes active (the bucket view shows `pin_confirms_itself`); otherwise the review lists the row. Boot and the switch of a migrate job are not checked.
- **Breaking for admin API clients:** the values of `X-DGP-Confirm-Encryption-Downgrade` and `X-DGP-Confirm-Key-Removal` are now percent-decoded after the split at each comma, like the new storage header. A value that holds `%`, `,` or another byte outside `A-Z a-z 0-9 . _ : -` must be sent percent-encoded. A row of `encryption_downgrades` now also has `token`, the encoded subject: send it as it is.
- **Breaking for admin API clients:** every write of a user, group, sign-in provider or group mapping rule (`PUT`, `DELETE` and `POST .../rotate-keys`), and the full IAM import (`POST /_/api/admin/config/declarative-iam-apply`), now needs an `If-Match` header (UX hunt r17). Send the `version` that the row showed when you loaded it, or `If-Match: *` to write over any version. A write with no `If-Match` answers `428` `version_required`. A header that holds no version (for example `123` or `true`) answers `400` `invalid_version`, and so does a body with a `version` field: the version goes in the header, and the proxy never read a body field. A version that the row no longer has answers `409` `stale_version`, as before. In each case nothing is written. Before, a write with no `If-Match` was not checked, so a client that sent its version in the body overwrote the edit of another admin with no warning. Config document and section writes keep an optional `If-Match`. Both interfaces send `*` for the edits that change one switch or the members of a group.
- An access key ID that an admin chooses (create, rotate, or an edit that changes the key) must now have at least 16 characters, as on AWS (UX hunt r18). A shorter one answers `400` "The access key ID must have at least 16 characters, use ASCII characters and have no spaces." A generated key ID has 20 characters. A key ID that the proxy already stores keeps working, also when a rotation changes only its secret. A declarative IAM apply, a backup restore and the bootstrap key pair keep their key IDs as they are.
- A failure count of the sign-in limits now ends only after one full window with no failure (5 minutes for an address, 1 hour for an account), not at a fixed time after the first failure (UX hunt r18). Before, the progressive delay spread the failed sign-ins of a client that sent one request at a time over more than one window, so the count started again and the client never got the `429` answer "Too many failed sign-in attempts. Try again in 10 min." with `Retry-After`. The S3 counts per address and access key ID follow the same rule. `DGP_RATE_LIMIT_WINDOW_SECS` and `DGP_RATE_LIMIT_ACCOUNT_WINDOW_SECS` keep their names and defaults, and each is now at least 30 seconds: a smaller value, `0` included, reads as 30. A wrong `/_/metrics` bearer token now counts per address and bearer token, as an S3 access key does, and no longer per address: a scraper with an old token makes only the bearer token wait at its address (`429`, the correct token too), and an admin can still sign in from that address.
- A user secret that an admin chooses (create, rotate, or an edit that sets the keys) must now have at least 16 characters (UX hunt r17). A shorter one answers `400` "The secret access key must have at least 16 characters." A generated secret has 40 characters. A secret that is already stored is not checked again, so a user with an older short secret can still sign. The bootstrap keys, the YAML config, a backup restore and a config sync are not changed by this rule.
- Every duration setting now has a maximum, and the event delivery durations have minimums (UX hunt r15). A config change that sets a duration above its maximum (for example `storage.replication.tick_interval: 100000d`) is refused with the field, the value and the allowed range, and both interfaces show the same range. `event_delivery.tick_interval` must be at least 1s and `request_timeout` at least 500ms; before, `0s` and a `retry_max` of `1s` saved without a warning, and the dispatcher used another value. The dispatcher, the replication scheduler and the lifecycle scheduler read the same table of ranges as the config check. A minimum message now writes the limit in whole units (`below the minimum of 1m`, not `60s`).
- A change to the config now refuses a duration or a count that the proxy cannot use, with `400` and a message that names the field and the allowed values: `lifecycle.tick_interval: banana`, a `tick_interval` below its minimum, a replication or event delivery duration that does not parse, `replication.transfers: 0`, `event_delivery.batch_size: 501`, `advanced.jobs.lease_ttl: 1s`, and the other durations and counts of the replication, lifecycle, jobs and event delivery sections. The section `PUT`, the dry run, **Import Settings**, the document apply and `config lint` use one list of these values. Before, the write answered `ok` with a warning, stored the value, and the proxy used another value at run time. A value that the config already holds stays a warning, so an edit of another field is not blocked.
- A browser that opens the bare address of the proxy (`https://<proxy>/`) now gets a `302` redirect to the admin UI at `/_/`. Before, the request reached the S3 API as an unsigned ListBuckets request, which answered `403` and wrote a `login_failed` (`missing_header`) entry to the audit log. The proxy redirects only a `GET /` request with no query string, no `Authorization` header and no `x-amz-*` header that a browser sends to open a page (`Sec-Fetch-Mode: navigate`, or an `Accept` header that lists `text/html`). Every other request to `/` is an S3 request as before: an unsigned `GET /` from an S3 client still answers `403` and is still in the audit log. The request trace (**Diagnostics → Trace**) shows the redirect.
- A row with a title and a body in the new interface (switches, selects, links, properties, the System page) now reads as two levels. The title is semibold, there are 4 px between the title and the body, and the pair has 8 px above and below it in the row.

### Fixed
- When another admin renames a group while you press Add Member, the group page stays on the group (UX hunt r50). Before, the page said "No Group Named g1 … It does not exist, or it was deleted" and the dialog closed. Now the refusal line in the dialog names the new name ("Name: now g2"), the page finds the group by its id, and the address moves to the new name when no dialog is open, with a notice that another admin renamed the group.
- The Buckets list shows the backend that a route names, also when that backend is down (UX hunt r50). Before, when a bucket was routed to a backend that does not answer and a bucket of the same name existed on another backend, the list showed the other backend, in both interfaces, while the object browser said that the backend of the bucket does not answer. The unavailable row of a route now has the same rank as a live routed row, so it wins.
- In the classic interface, a refused Duplicate of a user or a group keeps its dialog and the typed name, and shows the refusal line in the dialog (UX hunt r50). Before, the dialog closed, the name was lost, and a toast covered the page title.
- The refusal line of Duplicate User names the changed field, as Disable and the member changes do (UX hunt r50). For example: "Another admin changed the user dana (Permissions) after this page showed it". One function now words every such line, and a new name of a renamed row is part of it.
- A toast that reports a failed request stays until you close it (UX hunt r50). Before, the long refusal sentences left after about 5 seconds, before they could be read. Every such toast in the new interface goes through one function; a source guard fails when a failure toast skips it.
- After a refused save, a dialog of the new interface shows and writes the value of a field that only the other admin changed, also when you changed another field of the same unit or of a linked field (UX hunt r50). Before, in Edit Rule of a mapping rule, when you changed the Value and another admin changed the Group, the form kept the old group, the line said "You both changed: Match value, Group id", and the tick "Replace Group id" wrote the old group over the change of the other admin. Now the form shows their group, the line says "Their change stays: Group id", and "You both changed" names only a field that you both changed to different values. Because their group and your value are parts of one rule, Save waits for the tick "Save with their Group id", and the save then writes your value with their group. When you choose another value in that field after the refusal, the save writes your choice. When a third admin changes the field again, the tick is needed again. A destination that you turn on while another admin moves its receiver (type, URL, channel, bot token or headers) needs the same tick, also when only the fingerprint shows that the other admin changed a secret. Before, the line said "Their change stays: URL (a secret)" with no tick, and the next Save turned the destination on with the URL of the other admin. The same applies to every row dialog of the new interface: a mapping rule, a permission rule, a backend connection, a sign-in provider, an event destination, a replication or lifecycle rule and a request rule. Every such dialog now takes its form from one hook, and a test fails when a dialog keeps its own form.
- Two admins, one group (r49 X2): every member change in the admin interface (a member added or removed on a group page, a user added to a group or removed from it on a user page, a new user with a group, Add to Group for selected users, and Duplicate of a user or a group) sends the version of the group that the page shows. Before, these changes sent `If-Match: *`. So a user that one admin added to a group got the wider rules that another admin had just given the group, with no notice. Now such a change is refused, the page shows the stored group, and a line names what changed (for example "Another admin changed the group Engineering (Permissions) after this page showed it, so nothing was saved"). Nothing is sent until the admin presses again. Enable and Disable of selected users do the same, and the line names the users that changed. When the proxy did not answer the new version of a changed user, the notice offers no Undo and asks for a reload of the page, because an Undo with the old version would be refused as a change of another admin. The interface can no longer send `If-Match: *`: a row with no version is refused before a request goes out. The classic group form adds the members of a new group in its create request.
- After a refused one-click change (Enable, Disable, a member change), when the page could not read the stored row, the line said that the page showed the stored row. Now it says that the page could not read it, and asks the admin to reload the page.
- After a refused save, the line of a dialog put a secret that the proxy cannot show under "You both changed" when another field of its unit changed too, or when the unit was linked to a change of the other admin. For example, after another admin changed the access key ID of a backend, an endpoint edit named "Secret Access Key (a secret)" as changed by both admins. Now such a secret is always under "The proxy cannot show if another admin changed". The tick that it needs stays.
- A delete job, the cleanup of a migrate and the purge of old plaintext versions on a backend that throttles (503 `SlowDown`) or does not answer no longer count a refused `DELETE` as done or as failed (UX hunt r31). The walk keeps the key unsettled, the cursor stays, and the job goes back to the queue with the text of the backend. A key that never answers fails alone after 5 tries and the failure names it. A migrate that removes its staged copies or its source objects asks again before it gives up. A delete job that tries a page again sends only the keys that the earlier try did not answer, so an object that a client wrote again in between stays. The job row keeps those answers with the cursor, so a restart in between changes nothing. A failure that the store refuses (a shutdown) leaves its key unanswered, so the redo sends it again. The purge of plaintext versions counts and audits the versions that a partly failed request deleted. A version that never answers fails alone after 5 tries, one try for each run of the job, and its failure names the key and the version; the audit log has the entry `encryption_conversion_version_not_purged`. The purge goes on with the later pages, and the conversion still closes: the version is old history, not an unconverted object. The run counts the version as failed, and its note says that a later run that purges again deletes it. Before, a throttled `DELETE` counted as a failure and the walk went on, so objects stayed behind; a throttled entry in the answer of a version purge was counted as "not deleted" and the purge passed it.
- A key that a job fails again (a page that runs again after a stop) keeps one failure row and one count (UX hunt r31). Before, each run that gave up the same key added a row.
- A long file name no longer widens a row of the upload queue on the classic Upload page past its card (UX hunt r31). The row had one grid column that grew with the name, so the card clipped the status and the buttons at 360 px. The column can now shrink, the name is cut in the middle, and the full name stays in the `title`.
- A config DB that a start with a wrong key moved to `deltaglider_config.db.bak` now comes back (UX hunt r31). Before, a start with the original key moved the backup back into place only when it held IAM users, so a node with legacy credentials only stayed locked: `/_/ready` answered `503` `config_db: key_mismatch` and every S3 request answered `503`. Now the start that moves the database aside marks the empty database that it makes in its place (the placeholder), and the server can only read it: while the config DB is locked, every change of users, groups, providers, mapping rules and sessions answers `503` `config_db_locked`. A later start moves the backup back only over the placeholder of the same park, as the park record entry below says. Any other live database stays in place. The start makes the placeholder in a temporary file and marks it before it moves it into place. The database moves with its `-journal`, `-wal` and `-shm` files, all or none, and the swapped-out live file is kept as `deltaglider_config.db.discarded`, or as `deltaglider_config.db.discarded-<n>` when that name is taken; before, a second recovery overwrote the first one. The audit log has the entry `config_db_recovered`. The recovery wizard (`POST /_/api/admin/recover-db`) answered `success: true` for a key that opens the backup, but changed nothing. Now it keeps that key in `deltaglider_config.db.recovery-key` (mode `0600`) and answers `success: true` with `restart_required: true` only after it reads the file back and the key opens the backup; when that check fails, it removes the file. At the next start the key opens the backup, the backup moves back into place, the config DB and the jobs DB move to the current key, and the file is removed. This works also when the wrong key stays in `DGP_CONFIG_DB_KEY` or in the key file. The wizard answers `409`, keeps no key and writes the audit entry `recover_db_refused` when `config_sync_bucket` is set (a recovery with another key would upload the database under that key to every instance: set `DGP_CONFIG_DB_KEY` to the key and restart), when no park record ties the live database to the backup, or when this release does not open the schema of the backup or cannot count its IAM rows.
- A backup of the config DB now replaces the live database only when the start can prove that both files come from the same incident (dbrecover follow-ups). Before, a `deltaglider_config.db.bak` that a key opened, for example a manual copy or a backup from an earlier incident, stayed next to a working database. When every user, group, provider and mapping rule was later deleted, the next start moved that old backup into place, so the deleted users and their access keys came back and the session revocations were lost. Now the start that moves a database aside first writes a park record, `deltaglider_config.db.park`. The record holds the random salt at the start of the backup file and the salt of the placeholder file, and SQLCipher keeps each salt for the life of its file. A later start moves the backup back only when a key opens it, this release opens its schema and counts its IAM rows, and the salts of both files on disk match the record. The number of IAM rows in either file no longer decides anything. A backup that no record ties to the live database is a stray backup: the start never uses it and never deletes it, writes a warning and the audit entry `config_db_stray_backup`, and `/_/ready` shows `"config_db_backup": "stray"` (a proven backup shows `"parked"`). The live database stays in use when it holds IAM rows. When it holds none, or no key opens it, the S3 API stays locked, because it can be the placeholder of an older release. A start that stopped between the two renames of a park puts the placeholder that the record names in place. Every start that does not lock removes the park record, so a record exists only while its placeholder is the locked live database: a placeholder that became the working database, for example after the backup was emptied, is never replaced later by a copy of the old database. The park record, the park and the move back sync their directory after each write or rename, so a power loss does not undo a rename.
- **Breaking for a node that a release before this one locked:** such a node has no park record, so it stays locked after the upgrade, also with the original key, and the recovery wizard answers `409`. To use the backup, stop the proxy, move `deltaglider_config.db` to another name, move `deltaglider_config.db.bak` to `deltaglider_config.db`, and start the proxy with the key that opens it. The log of the start gives the same steps.
- A locked start no longer deletes the sync merge base (`deltaglider_config.db.sync-base`). Before, every start that opened the placeholder removed a base that no key of the start opened, but on a locked node the base is under the original key. After the recovery the merge had no base, so it ran as a union with no deletes, and the users that other instances deleted during the incident came back. Now no file next to the database is removed while a `.db.bak` exists, and the first start after the recovery re-encrypts the base with the current key.
- A backup whose IAM rows do not count, for example because the file is busy or a table is missing, is now unusable and the node stays locked. Before, a failed count read as a backup with no rows, so an empty live database next to it unlocked with no users.
- A migrate, re-encrypt, backfill, bulk copy or lifecycle transition on a backend that throttles (503 `SlowDown`) or does not answer now no longer counts the refused object as a failure (UX hunt r31). The walk now never settles such an object: the cursor stays before its page, nothing counts it, and the job goes back to the queue with the text of the backend. Before, a migrate that a throttle stopped saved `1 failed`, and when the throttle ended the job copied everything and then failed with "1 object(s) were not copied because the destination backend refuses their key names: , and more … Rename or delete these keys", which named a wrong cause and no keys. That text now appears only for real key refusals, and it lists the keys, also after a resume. A resumed job also starts its counts from its saved cursor, so a page that the resume redoes no longer counts its objects twice: a migrate of 40 objects showed "58 copied" before, and the counts of every migrate, re-encrypt and backfill now stay at or below the total. One key that always answers 5xx no longer stops the rest: after 5 tries a re-encrypt, backfill, bulk copy or lifecycle transition settles that key as its own failure, names it, and goes on with the rest of its page, also in a walk that runs several objects at once (a migrate still stops, because it must not skip an object). The try count of a given-up key stays until the walk ends, so two stuck keys take about 9 runs and not 25. The first page of a move that a throttle stopped runs again as a first run: a source whose destination already holds the same bytes stays, and the job reports it as skipped. No item starts after an item that ended unanswered, and an adopted object that ended in the same page is still recorded. A backfill treats a lost race (the object changed) as a failure of the next run, and a real 503 as unanswered.
- A page that lost a lazy-loaded file while it loaded no longer stays blank (UX hunt r30). When the browser aborts the requests of a page, for example with `net::ERR_NETWORK_CHANGED` during the first load, a screen file or its CSS could fail to load, and nothing tried again, so the app never showed. Now every lazy screen of the classic and the new interface loads through one function (`src/chunkRecovery.ts`). A failed file, or a `vite:preloadError`, reloads the page once and records the reload in the session storage of the tab. If a file fails again, the page shows "The page did not load" with a **Reload** button. The record is forgotten when the page has shown no error for 10 seconds.
- Six defects of external sign-in pages and setting messages are fixed (UX hunt r30). The sign-in page of a provider that cannot sign in, that is unknown or that the proxy cannot reach is now one plain sentence for the visitor ("This sign-in provider is not available. Ask your administrator." or "The proxy cannot reach the sign-in provider…"); the setting error, the issuer URL and the provider name stay in the log and in the admin list. Before, a provider with a cleared client secret answered raw JSON "This provider no longer exists.", and a provider with refused settings printed the setting keys. A provider that sent no email address now gets "The sign-in provider sent no email address for this account.", not "did not confirm your email address". A wrong type in `extra_config` now names the setting (`The field "extra_config.allow_local" must be true or false.`). A section write and a config apply now refuse an unknown setting with the sentence of the admin API (`The field "auth_providers[0].extra_config.allowed_domains" is not known here. Use one of: …`), not with the parser text. In the classic provider form, the note that a save clears the stored client secret now shows once, under the client secret, and the classic recovery wizard shows its error under the key field.
- Nine defects of replication, Backends, the object list and Event delivery are fixed (UX hunt r30). A replication run that a throttling backend aborted now resumes at the first object that the backend refused; before, the cursor had passed the refused objects, the next run said "Completed" with no copy, and only the run after that copied them. The classic Backends page now has **Make default backend** in the actions menu of a backend, and **Remove backend** of the default backend is off with the reason. In the classic object list, pressing Enter on a folder row now always leaves the focus on the page content. The classic Lifecycle and Replication rule rows now say "next run in" with the same time as the new interface. A new Event delivery destination no longer shows "needs a URL" before you press **Review & apply**, and the review of the first save of a section lists only the settings that you changed, not every default of its group (Event delivery, Replication, Lifecycle). The text of a failed delivery now names the reason ("Connection refused"), never the host. A ZIP download that a request rule refuses now says that a request rule refuses the key, not that the user may not read it. The disable and delete questions for a sign-in provider end with a full stop.
- Five defects of the Lifecycle preview, names, backup errors, focus and Verify are fixed (UX hunt r29). The Lifecycle preview of both interfaces now says why an object is left alone: the objects that `qualify` ignores and the objects that `protect_younger_than` spares (`objects_ignored`, `objects_protected`), next to the objects that are not old enough or that a glob excludes. In the classic interface an icon that sits next to a text no longer adds its library name to the name of the control (a screen reader said "lock Credentials & mode"), and the **Size** button of a folder row now names its folder. A backup restore that finds a misspelled field in `iam.json` now names the field by its path (for example `The field "users[0].permissions[0].conditoins" is not known here.`) and no longer says "at line 1 column 3211"; a file that is not JSON gives a line and column only when it has more than one line. In the classic interface, focus now moves to the main region when Enter, Esc or Backspace changes the folder, so the next Tab no longer starts at "Skip to main content". A Verify Copies finding now says "Missing on destination" and "Extra on destination" in full, as the verdict does.
- Four defects of dialogs, Verify Copies and Sessions are fixed (UX hunt r28). In the classic interface, **Import settings YAML**, **Export settings YAML**, **Import full IAM (YAML)**, **Export full IAM (YAML)** and the **Share link** dialog of the object Details now keep their buttons in the dialog footer, so they stay in view when the dialog is taller than the window. Verify Copies no longer says that an object that is missing on the destination was "never copied": the audit keeps no copy history, so the text is now "present on the source, missing on the destination", and the `reason` code `never_copied` of a finding in `GET /_/api/admin/jobs/:id/verify` is now `missing_on_destination`. A replication rule in the classic interface now has **Verify Copies…** in its "⋯" menu, and the page opens the Verify tab of the rule from `?verify=<rule>` as the new interface does. A session of an external sign-in provider now shows the person (the name of the user) with the provider under it, not `provider:id`, in both interfaces; each item of `GET /_/api/admin/sessions` has the new fields `provider` and `user_id` (both `null` for a session that is not external).
- The classic Upload page now stays when the list of buckets chooses a bucket for you (smoke run 51857053333). Before, an account with no access that opened `/_/upload` lost its remembered bucket when its sign-in answer came, and the bucket list that came after it picked the first bucket and sent the page to that bucket's listing. A bucket that the list picks now never leaves the page you are on; a click on a bucket still opens its listing.
- Two small defects of dialogs and names are fixed (UX hunt r27). A dialog that is taller than the window now keeps its buttons in view in both interfaces: in the new interface the body of a confirm dialog scrolls under its title and the buttons stay at the bottom, and in the classic interface the footer of a dialog sticks to the bottom of the window (for example the tick dialog of a backup restore at 360 × 640). A test now refuses any element of either interface whose `aria-label` does not start with its visible text, and the accessibility scans check that rule in a real browser.
- The error page of a failed single sign-on now shows one plain sentence for each kind of failure (UX hunt r27). Before, it showed the words of the token check, for example "Code exchange failed: ID token validation failed: InvalidAudience". A wrong audience, issuer, expiry or nonce in the ID token now shows "The sign-in provider's answer was not valid. Sign in again. If it fails again, ask your administrator to check the provider settings." The cause stays in the proxy log. The page now has a `4xx` or `5xx` status (`400` for a provider answer that the proxy refuses, `403` for an account that has no access) and `Cache-Control: no-store`, where it answered `200` with no cache header. A failed OAuth login now writes a `login_failed` entry to the audit log with the provider as its target, as a wrong password does. A provider refusal and a callback with no code or no state now count toward the sign-in limit, as the other failures do. When the limit refuses a callback, the `429` page also has `Cache-Control: no-store`. The page of a credential store that is not ready, or of a full session store, is now the same themed page with `503`, `Retry-After` and one plain sentence, where it was a line of plain text. On every error page, the **Back to Home** link is now named by its visible text for screen readers, not by "Return to DeltaGlider Proxy".
- Three small defects of the restore and import dialogs are fixed (UX hunt r26). The cancel of the tick dialog of a backup restore in the classic interface now shows a plain note, as the new interface does, not a red error toast. The line about stored objects in the dialog **Encryption Turns Off** now names the title of the group on screen: **Stored Objects Not Readable** when a key is lost, **Stored Objects Not Served** when a location moves, as in the new interface (the classic import said **Not Served** for a lost key). A file whose name does not end in `.zip` now gets "Choose the .zip file from Download backup." in both interfaces, also when the file is a backup that was renamed; a `.zip` file that is not a backup still gets "This file is not a backup zip."
- A backup zip or a settings YAML export that was taken while a bucket moved to another backend (a migrate job) now restores and applies after the move ends. Before, the file held the internal route of the job (`__dgmigrate_<bucket>_0`), and the restore or the apply answered `400` because no request may create that route. Now the export, the section reads and the `config.yaml` and `secrets.json` of a backup leave the route out. A config apply, a section write, the setup wizard and a backup restore keep the routes of a running job as the job made them and do not apply a route from the file; the answer has a warning that names the route. This also lets an export that was taken without the route be applied while the job runs.
- Seven defects of lists, dialogs and notices are fixed (UX hunt r25). A running migrate job no longer shows its staging name (`__dgmigrate_<bucket>_0`) as a bucket: `GET /_/api/admin/config` (`bucket_policies`), `GET /_/api/admin/config/section/storage` and `GET /_/api/admin/buckets` leave it out, so **Settings › Buckets** in both interfaces lists only real buckets. A restore of a file that is not a backup (a text file, or a zip under another name) now says "This file is not a backup zip." in both interfaces, once, instead of the text of the JSON parser. The classic **Jobs** row of a running job now shows its total and its bytes ("copying · 2 of 3 objects · 3.0 GiB"), as the new interface does. The cancel of the tick dialog of a restore now shows a plain note in the new interface, not red error text. The notice that the proxy does not answer is now a strip under the top bar in both interfaces, so it covers no sidebar footer or status bar, and it shows with the first failed request. The restart check now compares a change of `listen_addr`, `tls`, `blocking_threads` or `config_sync_bucket` with the value that the running process uses, not with the saved config: a change back to the running value needs no restart. `GET /_/api/admin/config` has the new field `restart_pending`, and the System page says that a restart is pending. The classic **Sync bucket** field no longer offers example bucket names.
- A config change that takes the `backend:` of a bucket away, or that removes or changes the backend that serves a bucket with no `backend:` of its own, is now judged at the backend that serves the bucket after the change (UX hunt r24). The router serves such a bucket from the first backend that finds it in its lookup order, so that backend is the first one in that order at the place of the old backend (the same path or endpoint). When that backend signs with another access key ID, the change is judged as if no backend serves the bucket, because another key of the same account can see the bucket too. A bucket whose key is not on that backend makes the apply refuse with the bucket, the key ID, the backend and the header that confirms it; when no backend serves the bucket any more, the refusal says so. Before, the check read the keys of the default backend, so a new default backend with the key let the change through, the router kept serving the bucket from its old backend without the key, and reads answered `400`. The storage row of a bucket now reads the keys of the backend that serves it, and the encryption-off check judges the same backend.
- A backup restore, or any other config write, that only turns encryption off for new objects now asks in the shared confirm dialog of both admin interfaces (**Encryption turns off** in the classic interface, **Apply the Change?** in the new one), then sends the write again with the ticks (UX hunt r24). Cancel changes nothing, and a restore then says "Nothing was restored. The backup turns encryption off for new objects, and the change was not confirmed." Before, such a refusal showed only an error. A change that has storage rows and turns encryption off lists both in one dialog, and Apply needs every tick. The new interface asks about a new default backend in the same dialog, in place of its own **Make … the Default Backend?** dialog. The YAML import dialogs keep their own ticks and do not ask twice.
- A config change after which a bucket's stored objects can no longer be decrypted now names it in the review and applies only with a confirmation (UX hunt r24). Before, a bucket moved to another backend that points to the same place, but without the key of the old backend, got no storage row: the review showed only "Encryption Turns Off", the texts said that old objects stay readable, and after the apply a `HEAD` or `GET` of an old object answered `400`. The keys that can read a stored bucket are now part of where it lives. A storage row of the review now names each key id that the new config cannot use for that bucket (`unreadable_key_ids`, with `same_storage` when the objects stay at the same place). This covers a new route or alias of a bucket (also a bucket with no route on a proxy with one backend, and a bucket that shares its stored bucket with an alias), a change of the default backend to a backend at the same place, a renamed backend that drops its keys, and a removed backend with keys. To keep the objects readable, keep the old key as the `legacy_key` of the bucket or the backend. The "keep their encryption" and "stay readable" sentences now show only when no storage row covers the bucket.
- A request or an answer that holds a control character (for example U+0001) now gets a `400 InvalidArgument` with a plain sentence, where it got a `500` `InternalError` "XML response contains a control character" (UX hunt r23). This covers every place where an answer echoes a value: the `prefix`, `delimiter`, `marker`, `start-after` and `key-marker` of `ListObjects`, `ListObjectsV2` and `ListMultipartUploads` (with `encoding-type=url` the proxy still encodes them, as before), a key or a version ID of `DeleteObjects` (the request deletes nothing), the key of `CreateMultipartUpload`, `CompleteMultipartUpload` and `ListParts`, any other query value (an upload ID, a token, `max-keys`), and the text of an error that names a key (it now shows the character as `⟨U+0001⟩`). A plain `ListObjects` or `ListObjectsV2` of a folder that holds a key with a control character (the filesystem backend stores such a key) now answers `400` and names `encoding-type=url`, where it answered `500`. Both interfaces show "The name holds a control character (⟨U+0001⟩). Rename the file." when an upload meets such a name, and no longer offer to try again.
- `deltaglider_build_info{backend_type}` and the backend type in the header of the Dashboard now follow a config apply (UX hunt r23). Before, the label was set at start, so it said `filesystem` after the setup wizard had changed the backend to S3.
- A running migrate job (and every other job that counts its bucket next to its walk) now shows its object count as soon as the count ends, so its bar is determinate before the first page is saved (UX hunt r23). Before, the count appeared only when the walk saved its first page, which took more than 25 seconds for a few large objects.
- Twelve defects of names, dialogs and states are fixed in the interfaces (UX hunt r23, interface side). The classic Delete confirm, Details header and path, Preview title and every other dialog title and static dialog now show a hidden control of a name as its code point, as the lists do (`Delete "rtl/report ⟨U+202E⟩exe.txt⟨U+202C⟩.txt"?`); one wrapper shows them in every dialog, and a page-wide check marks any text or tooltip that a component did not route. The check leaves YAML and code views, editable fields and values that a person copies (keys, secrets, links) as they are, and every Copy button copies the raw value. The marked set now also holds blank fillers and joiners (U+2800 braille blank, U+3164 and U+FFA0 Hangul fillers, U+115F, U+1160, U+034F, U+17B4, U+17B5, U+180B to U+180D) and a variation selector that follows no emoji (U+FE0F after a letter); an emoji such as `❤️` shows as it was. The sidebar and the object list of a session with no S3 keys say the one sentence in both interfaces, with no code, no storage backend guess and no Retry. The classic **Share link** dialog has a name. The selected-row savings text reaches a contrast of 4.5 to 1. A user name that exists shows its error on the **Name** field only, and the error goes when the name changes; **Create user** shows "Creating the user…" and cannot be pressed again. **Add Rule…** is the first row of the Replication and Lifecycle rule lists in the new interface. The clear icon of a filter field is 24 px high and wide. A setup wizard endpoint with no scheme (`host:9000`) says so before any request. The warning of an encryption change in an import says "proxy encryption", not "the bucket key", when the encryption came from the backend. A running job shows the bytes that the proxy counted next to its objects.
- A multipart copy, a multipart PUT or a startup probe that the proxy cuts while its CreateMultipartUpload request is in flight no longer leaves an open multipart upload on the S3 backend. Before, the backend could make the upload while the answer with its upload ID was still on the way. A cut at that moment dropped the answer, so nothing aborted the upload and the backend kept its parts. The request now runs to its answer on its own task, and the proxy aborts the upload when the caller is gone.
- Six defects of names, notices and sign-in state are fixed in both interfaces (UX hunt r22, interface side). An object, folder, bucket, user, group or metadata name that holds a text-direction override (U+202E) or another hidden control now shows each such character as its code point (`⟨U+202E⟩`) in lists, paths, details, dialogs, menus, tooltips, page titles and toasts. Before, `report ‮exe.txt‬.txt` showed as `report txt.exe.txt`. A fixed warning and a success toast are now a polite status in the classic interface, and only an error is an alert (the **Restores can replace…** warning was read out on every load of the System page). A session with no S3 keys (an admin-password session) now says "This session holds no S3 keys. Sign in with an access key to list or open objects." in both interfaces. Before, the new interface said "You do not have permission" and showed an empty bucket. The review of **Change Encryption** for a bucket no longer shows "New writes to X are stored as plaintext" twice. The warning of an encryption change in an import now says "New writes to bucket db-archive use no encryption instead of the bucket key", without the internal mode names and key id.
- A server-side copy of a large delta object now uses a fixed amount of memory, whatever the size of the object (UX hunt r22). This applies to the copy and move jobs of the object browser, to `CopyObject`, to the replication, lifecycle and migrate copies, and to the repair that writes the delta of a copy again. Before, such a copy read the reference and the delta of the object into memory, and a bucket that the proxy encrypts held a second, encrypted copy of each one. One copy of an 800 MB object used about 2.4 GB of memory. Now the copy reads a body above the spool threshold (`DGP_SPOOL_THRESHOLD_BYTES`) into a spool file before it takes the lock of the destination. Three copies of an 800 MB object at the same time used about 110 MB. When the spool has no room, the copy does not wait: it copies the object the normal way. A body that the proxy writes from memory can no longer be larger than the spool threshold. A server-side copy of a delta object now sends one more `HEAD` request to the destination. A copy that must not replace an existing object (a bulk copy that skips existing objects, or a `CopyObject` with `If-None-Match` or `If-Match`) checks the destination first, so a refused copy reads nothing from the source. A delta that is not smaller than its object is now never kept, also when `max_delta_ratio` is above 1.0: the object is stored whole.
- The re-encrypt job, the metadata heal job and the streamed copy of a large object now use a fixed amount of memory. Before, the re-encrypt job read each reference and each delta that it stored again into memory, whatever its size, and the streamed copy of an object above one part held its parts outside the memory budget. Now the re-encrypt job reads a body above the spool threshold (`DGP_SPOOL_THRESHOLD_BYTES`) into a spool file, and it reads it before it takes the lock of the object or of the folder. The metadata heal job also reads a reference before it takes the lock of the folder. Under the lock, each job checks that the object is still the version that it read, and it stores nothing when a client wrote the object in the meantime. When the spool or the memory budget has no room, a job does not wait with a lock held: it tries again a few times over about 4 seconds, and then it leaves the object for later. At the end of its walk, the job tries each such object once more. An object that it still cannot do is counted in the new `deferred` counter of the run (the run counters, and the job detail of `GET /_/api/admin/jobs`), and the job ends as completed with the note "done with N deferred". A job that stops and resumes does not walk again the objects before its saved position, and it keeps their deferred count. A re-encrypt job with a deferred object does not close the conversion window and does not delete the old plaintext versions, so run it again to finish the work. An object that can never fit in the spool fails with `SpoolTooSmall`, as before. A streamed copy now takes the memory of its parts from the memory budget (`DGP_INGEST_MEMORY_MAX_BYTES`), and all streamed copies together use at most half of that budget. When the budget has no room, a streamed copy runs one part at a time. With `DGP_INGEST_MEMORY_MAX_BYTES=0`, every streamed copy runs one part at a time.
- Five nits of times, sharing, downloads and focus are fixed (UX hunt r21, interface side). Every relative time ("5m ago") in both interfaces now shows its absolute time in the zone of the browser as a tooltip, in the one format "Dec 24, 2026, 8:51:22 AM UTC": the Sessions of both interfaces, the runs and failures of the new Jobs page and the classic job tables, and every other list cell, card and tooltip that showed only a relative time. The classic Jobs tooltip had no zone name and another format, and now uses the same format. Text that holds a relative time, such as a tooltip, now adds the absolute time in brackets. The classic **Share** button now opens a choice of 1 hour, 24 hours, 7 days or a custom time (up to 7 days), as the new interface does, and says the exact end time before the link is made; before, it made a link for 7 days at once and offered the other choices only in a menu. **Save as deltaglider_proxy.yaml**, **Save as deltaglider-iam.yaml**, **Download Keys**, **Download Key File**, the IAM export of the classic interface and every object download now say so in a message, as **Backup** did; every download now goes through one function that needs this message. When a classic upload ends, keyboard focus moves to **Done** (or **Back to browser** when no file landed) and no longer falls to the page.
- A change that turns encryption off now has a plain refusal and a confirm control in both interfaces (UX hunt r21). **Import settings YAML** (new and classic interface) shows one sentence for each bucket, backend or default route ("New objects in bucket db-archive will be stored without encryption.") with its own tick box, and a confirm button that sends the same YAML again with `X-DGP-Confirm-Encryption-Downgrade` for exactly the ticked subjects. The proxy still judges every request, and no confirm is automatic. The refusal body of a section write, `POST /_/api/admin/config/validate` and `POST /_/api/admin/config/apply` has a new field `encryption_downgrades` (`subject`, `kind`, `name`, `before`) when downgrades are the only reason for the refusal; a section editor that has no confirm control shows the same plain sentences, not the header and the CLI flag. The new interface has **Duplicate User With Fresh Credentials…** and **Duplicate Group…** in the menu of a user row and a group row, with the same name rule and the same copy as the classic interface.
- The Bucket row of Effective Access on a user page now shows a disabled dropdown while the list of buckets loads. Before, it showed a text field, and it turned into a dropdown when the list arrived. Text that an admin typed in the field then did not show in the dropdown, and the request used it. The row now becomes a text field only when the proxy has no bucket or the list does not load.
- Ten defects of lists, dialogs and job rows are fixed (UX hunt r20, interface and admin API). A user, group, job, rule or event that another admin deleted now closes the dialog and drops its row in the new interface for every dialog that acts on it (a user delete, rotate and add-to-group, a group rename and add-members, a job removal, a rule **Run Now**), and the classic interface drops the mapping rules of a provider that is gone and says "This session no longer exists." for a session that is gone. A job that waits behind another job on the one-at-a-time lane (re-encrypt, migrate, backfill) now shows "Waiting for job #3 (re-encrypt) to finish." in both interfaces. The job row of the admin API has a new `waiting_for` field (`{ id, kind }`) for it, and the classic interface no longer shows "running 50s" for a job that has not started. A size just below a unit edge (1,048,575 B) now reads "1.0 MiB", not "1024.0 KiB". The first-load spinner of the new interface has text and `role="status"`. The classic sidebar marks the bucket that the page shows, also when its backend is down. The classic header shows no lone "›" when no bucket is open. A lifecycle or replication rule name of more than 64 characters is now refused when the change is saved, with a sentence that gives the limit and the length; a name that is already stored stays a warning. The classic Upload folder field wraps the **New folder** button at 320 px, so its placeholder is whole.
- The setup wizard now changes only the settings that it asks for (UX hunt r20). A re-run on a configured proxy sends its answers to the new `POST /_/api/admin/config/setup`, and the proxy sets them over the running config: the admin access key and secret key, the connection of the default backend and the one public bucket. Every other setting stays as it is, for example the listen address, the request rules, the bucket settings and the advanced settings. Before, the wizard sent a whole new config document, so the settings that it does not ask for went back to their defaults. The notice before the steps now names what the wizard can change, and the Review step lists each change from a dry run (`POST /_/api/admin/config/setup/validate`). **Copy YAML** on the Review step now copies the text that shows: the secret keys only after **Show secrets**, and a sentence next to the button says so. The Review step and the YAML header say that the YAML is not a complete configuration and must not be imported as one, and both **Import YAML** dialogs now say that every setting that a document leaves out goes back to its default. While IAM users exist, the Review step says that S3 clients sign with their IAM keys, and the browser keeps its keys after the apply (before, it said that the new bootstrap key signs requests and switched to it). The Review step says that the apply tests the connection to the storage backend. A new S3 access key ID in the wizard drops the session token of the old key. A failed **Test Connection** now answers a plain sentence for each kind of failure, with no setting or variable name; a host name that points to the proxy host itself or to a cloud-metadata address gets its own sentence. The documentation path in that sentence is a link to the configuration reference in both interfaces.
- An item that another admin deleted now answers with its own sentence in both interfaces, for every kind of item (UX hunt r19). A request for a missing user, group, provider, mapping rule, session, backend, bucket, job, rule, event or event destination answers `404` with `not_found`, an `entity` field, and "This <item> no longer exists." (before: "Not found: Auth provider ID 1", "No such session", "Job not found." and, for an event, `409`). A job that was cancelled after it was deleted now answers `404` too (before: `409`). The new and the classic interface show that sentence, close the dialog or the page, and remove the row, also for a group (new interface), a bucket (new and classic interface; the classic one showed the backend text and the request id), a backend, an event, an event destination and a rule. The sentence keeps its final period. The admin API has one constructor for this answer, so a new route cannot send another text.
- Seventeen defects of text, focus and layout in the new and the classic interface are fixed (UX hunt r19, interface side). The Settings gate of an account whose admin rule holds only for other network addresses now says so in both interfaces. The classic **Create backend** form checks the used name before the endpoint. A link in a server sentence now reads "See the S3 backend docs." (the label is a noun phrase that completes "See"). The classic Groups conflict banner says that the typed text stays in the form and that loading replaces it. The banner of the new Users and Groups pages ends with a period and does not repeat its body. **Allow Local Receivers** names at most 3 destinations and then "and N more". The lines of System Logs are one tab stop: the arrow keys, **Home**, **End**, **Page Up** and **Page Down** move between them, and **Enter** or **Space** opens a line. A cut name shows its full text as a tooltip in every place that cuts text. An invalid bucket name in a replication or lifecycle rule shows the name error, not "Create it first", and the lifecycle dialog shows it beside the field. The text of a refused rule now quotes the rule and the bucket in single quotes. The Dashboard header says that **Storage Savings** did not load instead of "Updated". "Jobs Cannot Be Loaded" and "Metrics Cannot Be Loaded" have no article. A classic bucket row with a name field is no longer a button that holds a field. The page buttons of the classic Event Log, Objects and lifecycle preview tables are named by their number. The classic Upload page shows a neutral hint, not an error, for a start folder that the account cannot write. An account with no buckets sees no search or menu control and no empty sidebar column. **Run Now** on a rule that is turned off names the switch to turn on, not a config key.
- The sign-in counts per account now have a size limit (UX hunt r18). Before, every account name that a sign-in request named (for example the access key ID of `login-as`) added a count, with no limit. Now an account that the proxy knows (`bootstrap`, or an access key ID that exists) has a count of its own, which the names in requests cannot fill. A name that names no account counts in a separate table of at most 65,536 counts; one address starts at most 1,024 of them, and its further new names count together as one name. A count leaves only when its window or lockout ends. When that table is full, a failed sign-in for a new unknown name is not counted per account, the count per address still applies, and every sign-in that names an account waits 5 seconds before the check, for a known account too. The form-upload count and the `/_/metrics` bearer count of an address are also separate from the counts of S3 access key IDs, so failed S3 requests of an address do not change them.
- A sign-in check now counts against its limit while it runs, not only after it fails (UX hunt r18). Before, many guesses sent at the same time all passed the limit check before the first one failed, so they got more guesses than the limit allows. Now each check holds one place of the limit until it ends: a success or a request with no verdict gives it back, and a failure turns it into one failure. When the failures and the running checks reach the limit, a further admin sign-in answers `429` with `Retry-After: 5`; an S3 request is still checked, and when its signature fails it answers `503 SlowDown` after 5 seconds and is not counted. A request whose signature verifies is served as before.
- Eleven defects of the new and the classic interface are fixed (UX hunt r18, interface side). A classic bulk delete that the proxy refuses now ends with the reason ("1 object could not be deleted. You do not have permission to do this. Ask an administrator for access."), the same sentence as the new interface, and a classic Copy or Move shows the failed objects in plain words. Request rules and Event Delivery destinations have a filter in both interfaces. A user, group, backend, bucket, sign-in provider, mapping rule, session or event that another admin deleted now answers with its own name ("This user no longer exists."). The new detail pages and dialogs close the deleted item, and every list drops its row, also after a refused request. A failure sentence of the proxy keeps its capital and final period in the interface. The first-run wizard no longer names a config key or an environment variable. The New Folder dialog and the rename dialog check the length and the backslash of a name before **Create**. A doc path in a refusal is a link that keeps its heading anchor. A classic button whose accessible name did not start with its visible text (the run, failure and **All runs** buttons) now does. On a phone, the Objects title and the Name column get the room that the sides and the page margin left unused, and an account with no bucket sees no empty sidebar column.
- Five defects of admin answers are fixed (UX hunt r18). A lifecycle or replication rule that names a bucket no S3 backend takes (`ab`, `My_Bucket`) is now refused when the change is saved, with `400` and a sentence that names the rule, the field and the reason ("The lifecycle rule 'lc-ab' bucket \"ab\" is not a valid bucket name. A bucket name has 3 to 63 characters (this one has 2)."); a name that is already stored stays a warning, and the preview of such a rule answers `400` with the reason, not `500`. A backend that refuses a bucket name with a bare `400` on `HEAD` answers the same `400`. The text of a bucket or key that the backend refuses no longer shows the name of the request (`head_object: the storage backend refused the key name` is now "The storage backend refused the key name."). Every message of the admin API is one sentence that starts with a capital letter and ends with a full stop, and a test lists every error kind. **Add Backend** answers `409` "Backend 'x' already exists." before the path check and the connection test; before, a probe failure hid it. A request body that is a JSON array, a string or a number answers `400` "The request body must be a JSON object."; before, an array whose items fit the fields in order was accepted, and another array said `The field "[0]" must be text.` A client that matches the text of an admin message must match the new text.
- The failure count of an access key ID at an address now ends only when its window or its lockout ends (UX hunt r18). Before, when the table of these counts was full (65,536 pairs), the proxy forgot the oldest pairs that were not locked out, so failed signatures under many new key IDs could end the count of another pair. Now one address keeps at most 1,024 pairs, and its further key IDs count together as one key. When the table is full, a failed signature of a new pair is not counted and gets its usual answer (for example `403 SignatureDoesNotMatch`) after the longest delay, and a request whose signature verifies is served as before.
- Five defects of sessions and admin answers are fixed (UX hunt r17). A new sign-in now ends only the oldest session of the same user when that user has the most sessions it may keep. When the proxy holds the most sessions that it keeps (1,024), a sign-in of another user answers `503` `sessions_full` with a sentence that says why; before, it ended the oldest session of any user, the admin included. A sign-in with the bootstrap password is not refused for this reason, so an operator can always sign in; those sessions keep their own limit of 100. On the single sign-on callback page, this refusal is a plain sentence, as the other errors of that page are. Open-access browser sessions share a limit of 512 and replace only each other. A request of an admin whose admin rights were removed, or whose user was disabled, now answers `403` `not_admin` ("Your account is no longer an administrator."). An admin whose admin rule allows other client addresses only gets `403` `admin_address_not_allowed` ("Your account can use the admin pages only from other network addresses."); `admin_session_required` stays for a session that can use only the object browser, and `GET /_/api/whoami` now reports `user.enabled`. A request body that is not JSON, an empty body, a wrong query parameter and a wrong `keys` list of a ZIP download now answer `400` with one plain sentence ("The request body is not valid JSON.", "The query parameter \"limit\" must be a whole number of 0 or more."), never the text of the parser; this also applies to the optional bodies of clone and rotate. An S3 endpoint that the proxy refuses now gets a sentence that says what is refused and that an operator can allow http:// and private-network endpoints in the server configuration, with a link to the configuration reference, and **Test Connection** reports it as `error_kind: "endpoint"`, not `credentials`.
- Admin failures whose cause is the target or the account now give one plain sentence in both interfaces, and the page follows (UX hunt r17). A user deleted by another admin: **Save** in the classic interface says "This user no longer exists." and the row leaves the list (before, the form closed with no message), and the new interface says the same instead of "Not found." and takes the user off the list. An admin whose role was removed reads "You are no longer an administrator." and the admin pages close, with no sign-in dialog (before: "Session expired"); the same holds for a disabled admin ("Your account is disabled. Ask an administrator to enable it."). A disabled user with an open session reads that the account is disabled and not that the keys are wrong; the proxy answers an S3 request of a disabled user as a wrong signature on purpose, so the interface asks `GET /_/api/whoami`, which now returns `enabled` for the user. A bulk delete that the user may not do names the reason ("You do not have permission to do this."). The error of a rule preview ends with a full stop, offers **Retry** only when a second try can end differently, and a bucket name that cannot exist is no longer reported as a missing bucket. The text after a change in another tab says what to do ("The page now shows the current settings. Check them, then make your change again.").
- Six defects of lists and dialogs in the new and the classic interface are fixed (UX hunt r17). Every admin list that can hold more than 50 rows now has a filter: Replication, Lifecycle, Buckets, Sessions and the login activity in the classic interface, and Replication, Lifecycle, Sign-ins and group members in the new interface; each says when nothing matches. **Add Rule** and **Save Rule** of the new interface are no longer red: saving a rule changes no data, and the warning text of the rule stays. So **Enter** in a field of the dialog saves it (before, the red button ignored Enter). Enter never runs a red action in any dialog. The **Name** of a new rule starts empty with an example as placeholder (before: `rule`). **Back** with a dialog, a drawer or the command palette of the new interface open now closes it and stays on the page. **Esc** in an open suggestion list of the classic interface closes the list only, in every drawer and dialog. The YAML import and export dialogs of the classic interface are part of the URL (`?modal=yaml` or `?modal=iam`, with `mode=export`), so a reload, a shared link and **Forward** open them again, and a move inside a tab of the classic interface keeps `ui=classic`. In the classic Event delivery page an empty duration now shows its message under the field, and a message of the page banner names the field by its label (**Tick interval**, not `tick_interval`).
- Four defects of admin answers and messages are fixed (UX hunt r16). A request that names a bucket that no backend has now answers `404` "Bucket X does not exist." on every admin route that acts on a bucket, on the S3 and the filesystem backend: the preview of a lifecycle rule (it answered `500`), the usage, object list, search and ZIP routes, the scan, delete, copy, migrate and compression-health jobs, and the legacy key check. Every config warning and refusal now names a setting in words and not as `key=value` ("The replication heartbeat interval (1.5h) must be lower than the replication lease TTL (300s)."). No sentence of the proxy names an API path any more (the refusal of a config apply that removes a key, the notes of a changed bucket encryption, the boot advice for plain objects in an encrypted bucket); the text says what to do in the UI. A request body, query string or path parameter that is wrong now answers `400` with one sentence that names the field and the rule ("The field \"name\" must be text.", "The access key ID must not be empty, and must use ASCII characters and no spaces.") and not the text of the parser.
- A dropdown row of the new interface now moves to its own line on a phone for a chosen value of more than 14 characters (before: 18). A bucket name such as `e2e-1797984424448` (17 digits and letters) is wider than the half row that the dropdown may take at 390 px, and its end was cut off by 3 px.
- Every icon-only button, every text-less switch and every **Clear** button of a filter in the classic interface now shows its accessible name as its tooltip, and a caller cannot change that. Before, the **Delta compression default** switch on the Backends page had no tooltip, and some buttons showed a different text ("Refresh" for "Refresh object list", "More actions" for "More actions for backend X"). A longer note now follows the name in brackets ("Keyboard shortcuts (press ?)").
- The **⋯** button of a backend card in the classic interface now shows its full name as a tooltip ("More actions for backend X"). Before, the tooltip read "More actions", and a button with more than one backend card had a tooltip that did not start with its name. An icon button now keeps a `title` hint only when it starts with the button name.
- A refused name in a form now always gets the focus. A user or group name that the proxy refuses (`409` exists, `400` rule) showed its message, but focus stayed on **Create user** when the form rendered the message after the first frame. The focus step now waits up to half a second for the invalid field, for every form that moves focus to its first error.
- Four defects of admin answers and checks are fixed (UX hunt r15). A missing object now answers `404` ("Object X does not exist."), and every other failure that the request caused (a key or metadata that the backend refuses, an object above the size limit, an encryption key that the proxy does not hold) answers `4xx` with a plain sentence. A failure that a retry can clear (a throttled or busy backend, a full disk, a used-up quota) answers `503`. Before, all of them answered `500`. Two matches without a wildcard arm decide the status of each error kind, so a new kind must choose one, and a test lists every kind with its status. The text of a backend health cause now says what failed and what to do in plain sentences, and a connection that failed says why ("the host name does not resolve (DNS lookup failed)") and no longer shows "dispatch failure". The lease and heartbeat times of a replication rule are clamped at run time to the same minimums that the config check names (15 s and 5 s); before, the run path accepted 1 s. A filter preview of a bucket that does not exist on a filesystem backend now answers `404`, as it does on an S3 backend, and not an empty `200`.
- A filter preview, a bucket list or a new bucket on a bucket that does not exist now answers `404` ("Bucket X does not exist."), and a name or a request that the backend refuses answers `4xx` with a plain sentence, not `500` "internal server error" (UX hunt r15). One mapping, `AdminError::storage`, serves every admin request that reads or writes a backend.
- The text that a blocked bucket answers no longer says "re-checked every 30s". The proxy checks a closed backend every second for 2 minutes, then every 5 seconds, so the text now says that the proxy checks again by itself (UX hunt r15).
- A backend that the health check closed is now probed by one loop only (UX hunt r15). The 30-second health round also probed a backend that the recheck task already owned, with two attempts, so a 4-minute outage sent about 16 extra requests. The round now leaves such a backend to the recheck task.

- Six defects of dialogs and layout in the new and the classic interface are fixed (UX hunt r13). A title of a classic dialog (the Copy and Move question about existing objects, the Copy picker, Add request rule, the YAML dialogs) no longer runs under the close button: the title is a block that stops before the button, at every width. **New Bucket…** under the bucket list of the Objects screen now opens its dialog on the same page, so Esc or Cancel gives focus back to that button; before, it opened Settings › Buckets, and focus fell to the page heading. The classic 404 page wraps a long path instead of running past the screen. A backup file that is not a zip now gets the sentence "This file is not a backup zip." in both interfaces, instead of the text of the server. The classic dialog "This section changed in another tab or by another admin" now has the three answers (**Keep editing**, **Reload (discard my edits)**, **Review my edits against the new version**) in one footer, in the order and with the widths of the other dialogs. On a phone, a select of the new interface (the Jobs filters) stays beside its label when the chosen value is short; before, the longest option of the list decided, and the Bucket filter stacked under its label because of one long bucket name.
- Five defects of the new and the classic interface are fixed (UX hunt r14). The new Objects page shows "Uploading 1 File Here" for a new folder while an upload into it runs, not "Nothing Is Stored Here". The button of the classic top bar is named **Filter this folder**, because it filters the open folder only. The filter of the classic Audit Log fills its column at 390 px and shows its whole placeholder. A **Config only** restore says what it restored and what it kept (users, groups, OIDC providers and the admin password), not "0 users imported", and the result dialog of the new interface has one button, **Reload**.
- A duration or a count that the proxy refuses reads the same everywhere (UX hunt r14). A lifecycle `expire_after` of `banana` now answers `lifecycle rule 'r' expire_after is "banana". Write a number and a unit, for example 30s, 5m or 1h.` instead of "expected number at 0", and the validate and apply warnings no longer say "humantime". One function makes the message for the config checks, the lifecycle rules, the lifecycle run and the background jobs, and one function does so in the admin UI. The interval dialog of the new interface now shows its error and disables **Save** for the same values, so the preview "would use 1m" no longer shows beside a disabled button.
- A lifecycle **Preview** and a **Run now** of a rule on a backend that does not answer now answer `503` with the reason ("backend 'minio' is unavailable: ... run the rule again when the backend recovers"), as a replication **Run now** does. Before, **Preview** answered `500`, and both interfaces said "The proxy hit an internal error". Every admin request that reads a backend now maps a backend that did not answer to the same `503` (the filtered object list, the key search, the filter preview and the start of a maintenance job).
- A backend that the health check closed is now probed again once every second for the first 2 minutes, then every 5 seconds, with one request per probe, until it answers. Before, a probe waited 5 seconds and sent two requests 0.5 seconds apart, so the **Backends** page showed "Unreachable" up to 9 seconds after the backend answered (UX hunt r14); with the 4-second refresh of the page, the end of an outage now shows within 5 seconds in both interfaces. A round of the health loop that finds a backend closed starts the same probe, also when no request failed first.
- The log line of a restore that keeps the local admin password (**Config only**, **Keep this admin password**) now says that the password of the backup is not restored. Before, the line said only that the backup holds a password hash.
- An idle **Objects** page of a backend that does not answer now sends at most twice the requests of the same page with a healthy backend (UX hunt r13). The 60-second refresh of the listing made one attempt plus two SDK retries, so one tick sent three requests; it now sends one. The probe of an unavailable bucket and the fallback reload of a flagged bucket list now run every 60 and every 120 seconds when the session polls the health of the backends, because that poll tells the end of an outage.
- A bucket that a client creates or deletes shows in every later bucket list, also when a config apply replaced the engine at the same time. Before, an apply built a new engine with its own 5-second cache of the bucket list. A create or delete request that still ran on the old engine cleared only the cache of the old engine, so the new engine could answer the S3 `ListBuckets` request and `GET /_/api/admin/buckets` without the new bucket for up to 5 seconds, and the interface showed "No Bucket Named …". All engines of one run of the proxy now share one counter of bucket changes, and a cached list or bucket location counts only while no change has passed since its probe started.
- An IAM admin who rotates its own keys now sees the new keys and stays signed in (UX hunt r12). Before, **Rotate Secret Key…** in the new interface and a new secret in the classic user form ended the session at once, before the dialog with the new secret showed. A rotation still ends every session that signed in with the old keys. When the admin rotates its own keys, the answer to the request now also carries a new session of the new keys for the same browser, and that session holds the new keys for the file browser. This applies to `PUT /_/api/admin/users/{id}` with a new secret or access key and to `POST /_/api/admin/users/{id}/rotate-keys`. A rotation of the keys of another user does not change the session of the admin.
- An open Objects page no longer sends a request storm to a backend that does not answer (UX hunt r12). With a stopped backend, one idle tab sent about 130 requests per minute (the health of the backends once per second, the bucket list every 2 seconds, a probe of the bucket every 10 seconds); a healthy tab sends 15. Now one poll reads the health of the backends every 4 seconds, however many parts of the page show it. A bucket list that flags a bucket is read again 5 times at 2-second steps after the flag and after each recovery, and then once a minute. An unavailable bucket is probed every 30 seconds in a session that polls backend health. A down backend now costs about twice the requests of a healthy page, and the page still follows the end of an outage within seconds. A page also reads the health again every 4 seconds while a bucket list flags a bucket, so the Backends page and the Dashboard no longer wait for the 15-second poll.
- Six defects of forms, the Event Log and the Sessions page are fixed (UX hunt r12). In the classic interface, a user or group name that already exists now moves focus to the Name field and keeps the message in view; before, the message was above the visible part of the pane. An error banner scrolls into view when it shows. Creating or saving a group, and saving a user, now show a message, as the other classic pages do. The classic Lifecycle drawer no longer says "This rule no longer exists" while it closes after **Apply and Persist**. On a phone, the Event Log of the new interface shows no header row over its cards (a screen reader still gets the column names), and a relative time such as "43m ago" never wraps so that "ago" is alone on a line. The config file path on the server is not in any answer of the admin API now. The audit entry of a config apply names `config file`; before, it held the absolute path. The answers of a section `PUT` and of `POST /_/api/admin/config/apply` no longer carry `persisted_path` (a section `PUT` now carries `persisted`, as the apply does), `GET /_/api/admin/config` no longer carries `config_file_path` (`config_file_writable` stays), and the messages of a backup restore and of a config rollback say "the config file" and no path. `deltaglider_proxy config apply` prints `persisted: yes`.
- Four defects of the Event Log, the docs and the classic Logs and Users pages are fixed (UX hunt r11). The Event Log of the new interface was unusable on a phone: the Object column was one character wide, a path stacked one letter per line, the headers overlapped and the Requeue button was cut off. On a phone each event is now a stacked row (the path, then the status and the reason, then Requeue), and a path wraps in full at every width, in the Event Log, Search, the job failures and the classic event card; below 900 px the Occurred time moves under the path. In the docs, the check boxes of a task list (for example in "How to upgrade") now have the text of their item as name, and a diagram that scrolls sideways can be reached with the keyboard. On the classic Logs and Users pages the pane no longer scrolls around the log box and the user list: the panel takes the height that the page header leaves. The Enabled switch of the signed-in user in the classic Users page is now dimmed like any other disabled switch.
- Eight defects of forms and dialogs in the new and the classic interface are fixed (UX hunt r11). The classic Upload page now asks before an upload replaces an object, with the same rule as the new interface: an existing name asks **Skip Existing** or **Replace Existing**, a free name goes out with `If-None-Match: *`, and a name that the account cannot look up is written with `If-None-Match: *` and offers **Replace Existing** on its row when the proxy answers `412`. One module checks the names for both interfaces. The question of a copy, a move or an upload has the same buttons in both interfaces: **Skip Existing** is the primary button and **Replace Existing** is the quiet red one. A duplicate user or group name now answers `409` with "A user with this name exists" (or "A group with this name exists"), never the text of the database, and the classic form shows it under the Name field. Every admin write maps a database error in one place, `ConfigDbError::client_text`; the declarative IAM import uses it too. The classic interface no longer shows the path of the config file on the server: a saved apply says "Applied and saved", and the read-only banner and the failure texts name no path. The server no longer puts the path in the warnings of an apply that did not save. A lifecycle rule for a bucket that does not exist saves in both interfaces, with the same warning. **Copy To** and **Move To** of the new interface open on the current folder with no error, and say "already in this folder" after the user changes the target or tries to submit. The default name of a new rule is the plain name (`expire-old`, `rule`) when no rule has it, and the age error of a lifecycle rule reads "Enter an age greater than zero, such as 30d."
- A backend that answers again clears every sign of its outage in both interfaces, within seconds. After a restart of a storage backend, the Objects page kept "Backend Does Not Answer" and the label "Unavailable" on its buckets for minutes: the bucket list and the check of the bucket each ran once, and the proxy kept its 30-second listing cooldown of the backend after its health check had passed. One signal now tells every list that a backend answers again (the end of an outage seen by the health check, or the first answer of a check of the bucket). A failed listing, the bucket list and the check of the bucket then read again, and a bucket list that still holds an unavailable bucket is read every 2 seconds until none is left. The proxy lists a backend again as soon as its health turns healthy, not after the cooldown. A new QA spec (`qa-recovery`) stops and starts a real MinIO and checks both interfaces.
- A cancelled job now reports every object that it processed. A re-encrypt, backfill or migrate job saves its progress every 20 objects, and a cancel can stop the job between two saves. The job then finished the objects that were in flight, but it did not save the count of the objects since the last save, so the progress of the cancelled job could show up to 20 objects fewer than it rewrote. A job that stops for any reason other than a lost lease (a cancel, a full disk, a failure, a shutdown) now saves its progress before it stops. The cursor stays on the page that was in progress, so a new job does that page again and skips the objects that are done.
- Six defects of the new and the classic interface are fixed (UX hunt r10). A listing that failed because a backend did not answer is read again as soon as the backend answers; before, the Objects page kept the error until the next 60-second refresh. The link **Bucket settings** in the Details pane, and every other link in running text of the new interface, now has the accent colour and an underline; a source test fails for a link without a class. An account that cannot see any bucket no longer sends a listing request for the bucket that its browser remembered from an earlier session, so the browser console shows no `403`. An object path in a table (Event Log, Search, the failures of a job, the Audit Log on a phone) wraps at phone width instead of being cut in the middle. The classic interface no longer makes the page taller than the window: the layout has a fixed height and its main area scrolls, so the admin pages show no second scroll bar, and the System logs list scrolls inside its own box. **Delete User…** and the **Enabled** switch of the user that you are signed in as, in both interfaces, are off and name the reason; the server still refuses the request with `409 own_identity`.
- Five defects of replication rules and bucket names are fixed (UX hunt r10). A replication rule whose destination lies inside its own source (the same bucket, a deeper prefix) is now refused in the rule dialog, with the same rule as the proxy: the destination may not hold the source, and may not lie inside it unless a glob stops the copy of the rule's own output. Before, the dialog accepted it, and the proxy refused it with a message that repeated the rule name about 100 times; the message now names each rule once. The admin API and the rule dialog now also refuse a rule whose source bucket does not exist, as they did for the destination. A replication run that fails as a whole now backs off: the rule runs again after 1 minute, then 2, 4, 8 minutes and so on, and the wait never grows beyond the interval of the rule. The proxy reads the count of failed runs in a row from the run history, so a restart keeps it, and a run that does not fail resets it. Before, a failed run of a rule with a 24-hour interval ran every minute for as long as the failure lasted. A failure that names a missing bucket now reads "The bucket X does not exist" in both interfaces, in the failure lists and in the run reasons. The Scope column of the classic Jobs page now shows the destination prefix (`releases/apps/ → releases/copies/`), and its status cell shows the failure count once. The S3 `CreateBucket` request now answers with the reason for each bucket-name rule that a name breaks (length, uppercase letters, consecutive dots, an IP address, a hyphen at the edge, a reserved prefix or suffix), in the same words as the New Bucket dialog. Before, it answered "The specified bucket is not valid." for most of them. One list of names and sentences, `tests/fixtures/bucket_names.json`, is read by the tests of both sides.
- Five wording and layout defects of the new and the classic interface are fixed (UX hunt r9). The caption of **Admin Password** on the Credentials page ended in the middle of a sentence; it now ends with "the IAM database stays readable". The System page named the same limit "Largest File" in the Storage group and "Largest Object" in Space Limits, and wrote "19 GiB" in one place and "19.0 GiB" in the other; both interfaces now say "Largest file" and write every size of Space Limits in the same format as the Storage group. The **Key** field of Effective Access on a user page had no example, so it looked like an empty row; it now shows `builds/releases/app-1.0.zip`, as the Client IP Address field shows its own. The note under the Request Rules groups was one sentence of 79 words; it is now four short paragraphs. The buttons of a dialog now sit 24 px under its text, so the focus ring of Cancel (a dialog that deletes or runs a rule focuses it first) no longer touches the last line.
- Six defects of the Objects screen, the Jobs page and the error banners are fixed (UX hunt r9). The Dashboard of the new interface no longer scrolls into a blank area: the visually hidden tables of its charts sat in a scroll area that was not positioned, so they belonged to the page and made it taller than the window. Every scroll area of the new interface is now positioned, and a source test and a browser test (the document is as tall as the window on every page) check it. The marker of the folder that you look at (the empty object `folder/` that **New Folder** makes) is no longer a row, is no longer selected by **Select All**, and is no longer counted in the toast of a delete, in both interfaces: the listing leaves it out in one place. **Try Again** on the page of a backend that does not answer, and **Test Connection**, now send one request instead of three retries, so the answer shows at once. The Bucket page no longer shows the raw storage text of a backend that does not answer ("Backend unavailable (timed out or unreachable): … dispatch failure"): a text of this kind now becomes one plain sentence everywhere an error shows. In the new interface, the Search results at 390 px show the whole path and put the time under it. The Scope column of the classic Jobs table shows the whole "source → destination" and no longer cuts it in the middle.
- Four defects of forms and refusals are fixed (UX hunt r9). The New Bucket dialog and the S3 `CreateBucket` request now apply the full AWS bucket-name rules: a name with a dot next to a hyphen (`a.-b`), a reserved prefix (`xn--`, `sthree-`, `amzn-s3-demo-`), a reserved suffix (`-s3alias`, `--ol-s3`, `.mrap`, `--x-s3`, `--table-s3`) or the form of an IP address (`127.1`) is refused with `InvalidBucketName` (400) before the backend is asked, and the admin "create bucket on backend" request refuses the same names. One shared list of names, `tests/fixtures/bucket_names.json`, drives the Rust test and the interface test. A `400` or `409` answer of the backend to `CreateBucket` or `DeleteBucket` now reaches the client as a `4xx` with the backend code, not as a `500`. A replication rule is refused when its destination bucket does not exist or when its destination holds its source (same bucket, overlapping prefix); the rule dialog says so before the save, and the history of a rule shows the reason of a failed run in both interfaces. An administrator can no longer delete their own user (as for disable, the answer is `409 own_identity`), and a toast of the new interface offers **Retry** only for a failure that a repeat can change: a `4xx` refusal, such as 'you cannot disable your own user', offers none. The button of the "Close without the secret key?" dialog now reads **Close Without the Key**.
- Six defects of the Objects screen, the docs and the Sessions page are fixed (UX hunt r8). A menu of the new interface, for example the menu of a row, could end under the tab bar of a phone or at the bottom edge of a short window, so its last items could not be reached. Every kit menu now keeps to the visible area above the fixed bars, opens on the side with more room and scrolls inside when neither side is large enough. The Details pane now sits beside the list only from 1260 px, so the **Name** column keeps at least 240 px (at 1100 to 1160 px it shrank to 1 px). Inline code in the docs now wraps at 390 px, so about ten pages no longer scroll sideways, in both interfaces. A Search link (`?view=search&find=…`) now says which text Enter searches for: it starts no scan by itself, as before. On a phone, the Sessions list now shows how, when and from which address a session signed in, in full. An account whose rules reach no part of a bucket no longer sends a request for it from a link, so the browser console shows no `403` error.
- Wording and layout defects of the classic and the new interface are fixed (UX hunt r8). The Jobs table and the Replication table of the classic interface size their Job, Scope and Rule columns to their text, so a name or a scope is no longer cut in the middle while the Status column has free space, and the words of the Status cell show in full. The note of a finished bucket scan counts with a thousands separator ("3,314 objects, 71.7% saved"). The classic Details of a delta object in a bucket whose compression is off now show its savings, and the Details of a baseline file show its storage form (**Delta**) and one sentence about the baseline, as the new interface does: the card follows the storage form of the object, not the setting of the bucket, and both interfaces take the sentence from one function. An object stored whole shows **Original** in the classic Details too. In the new interface, the switch text of a lifecycle rule reads "An enabled rule runs on its schedule" (replication: "An enabled rule copies on its schedule"). A name with a hyphen, such as a bucket or a rule, no longer breaks at the hyphen in a dialog: the text of a dialog keeps the name whole while it fits on a line. **Sign Out Every Session…** names its reason ("Type an identity first") while it is off. The help text of the Event Delivery destinations, the System Logs page and the Heal Metadata and Re-Encrypt Buckets dialogs is split into short paragraphs, and a test fails when a help text of more than 60 words is one block.
- Pages of the new and the classic interface no longer disagree about a backend that does not answer (UX hunt r8). The Dashboard said "No buckets" with no warning when a backend was stopped: it read the health of the backends once, while the proxy still called the backend healthy, and the bucket list that already flagged the bucket did not count. One function now answers which backends do not answer, from the health of the backends and from the buckets that the list flags, and every page reads it: the Dashboard, the System page (a **Backends** row names the backend, and the disk status reads "Disk space is healthy" instead of "Storage is healthy"), the Objects screen and the classic System card. A failed listing now makes the health read again at once and every 2 seconds until it settles. **Try Again** on the page of a backend that does not answer shows that it is checking, and then the time of the answer. A source test refuses a page that reads a health status on its own. **Add Backend** on a directory without a `.dg-root` file now says that the file is missing and what to do, instead of "The proxy cannot reach the endpoint"; the health cause of such a directory reads "data directory not served" (the status stays `unreachable`) with the advice to create the empty file or to mount the volume. The text about the reference cache on the System page is a correct sentence, and the labels of **Space Limits** use title case. The monthly figure of the Dashboard, for example "under $0.01/mo", shows its words and unit in a small size and stays on one line.
- The **Stored As** column of the Objects list and the details of an object now use the same word. The first file of a folder (its baseline) read **Delta** in the list and **Baseline** in the details, because a LIST of an S3-backed bucket does not hold the SHA-256 values that prove a baseline, and a request for each listed object would make the LIST slower. Both interfaces now show the storage form only: **Delta**, **Original** or **Reference**. The details of a baseline still say in a sentence that later versions in the folder are stored as deltas against this file. The interface no longer reads `x-amz-meta-dg-baseline` from a LIST; a LIST of a filesystem backend still sends it.
- Eleven defects of the Objects screen are fixed (UX hunt r7). The "Bucket total" line now updates after your own upload, copy, move and Add Demo Data, as it did after a delete: one function reloads it after every write. The Details pane of an object that the account cannot read shows "—" and one reason, not 0 B, "None" or "0". The "With subfolders" line is gone for a folder without subfolders. The question about an existing name now says the destination once, uses the right grammar for 1 object ("1 object stays", "the other 0" is gone), and the buttons use the same words as the question (Skip Existing, Replace Existing). An upload by an account that can only write now shows "Waiting for your answer" in the Uploads panel until you answer the question, and the page sends no request that can only fail with `403`. **Rescan Bucket** in the Folder Menu shows the scan line with **Stop Scan** and a message when the scan ends. A short first crumb of the path bar sits next to its chevron. Counts everywhere show thousands separators, and one helper writes the singular and the plural. **Search Bucket…** (Folder Menu and Go To) is off, with the reason, for an account that cannot list the folder. The Stored As column says Baseline for the same object as Details once the object's details were read; on a bucket that sits on an S3 backend, the listing alone cannot tell a baseline from another delta. Every upload still sends `If-None-Match: *`, so no object is replaced without your answer.
- Seven defects of the Dashboard, the Jobs page and the logs are fixed (UX hunt r7). The Jobs page and the job detail named the account **admin** for a delete, copy or move that an administrator started in the file browser, while the Audit Log named the administrator; one function now decides the name of the starter for every kind of job, and `triggered_by` of `GET /jobs/:id/runs` follows it. A refused S3 request (for example `403 AccessDenied`, or `404 NoSuchKey`) is no longer written at ERROR level in the proxy log and on the System Logs page: s3s logs every operation error at ERROR, and the proxy now moves the ones with a status below 500 to DEBUG, so a server error still shows at ERROR. When a backend does not answer, the Dashboard says so at the top, says which backend, says that its buckets are not in the storage figures, and no longer shows "No buckets" or "Updated just now" for that case (both interfaces). On the Dashboard of the new interface, "N objects in M buckets" has the style of the other figures, and the title of "Recent Activity" has the same left edge as the other titles. On a phone, the three filters of the Jobs page are one line each: the choices of Status are "Every status", "Active" and "Failed", with a note under the filters that says what they list. The New Bucket dialog shows the Encryption row only when the name is valid (it said "Known after the name" before), and its example name is `my-bucket` (or the first free `my-bucket-N`), never the name of an existing bucket. The help texts of the delta ceilings and of the kept reference files on the System page are short sentences.
- Six defects of forms and menus in the new interface are fixed. A menu item cannot be off without a reason any more: the type of a menu entry has one field, `disabledReason`, and the item is disabled exactly when it is set, so "New Folder…" for a read-only account and "Run Now…" and "Stop Run…" of a rule that is off now say why. A field takes its own help or error under its input (`help` of a text field), and a box of two or more fields takes no caption (a source guard checks this), so the Name rule of New Group no longer sits under Description; every form of the new interface follows this. The Buckets and Settings Sections drawers keep Tab inside while they are open, and Esc gives focus back to their toggle. The Scope of a rule in the classic Replication table shows the whole "source → destination" and no longer cuts it in the middle. The words of the Replication and Lifecycle pages are shorter, the dialogs of a rule no longer repeat its name in the title, and the last run reads "Completed", as in the classic interface. The action that starts a rule at once is "Run Now" in both interfaces and in the docs; the classic interface and the docs said "Run once" for a rule that is off or paused.
- Five defects of the Details pane and the Objects screen in the new interface are fixed. The last crumb of the path bar now shrinks inside the bar: at 390 px it was wider than the screen and was cut off, and at 820 px the Details pane covered it, so the bar now ends where the pane starts. The Details pane now says why an object is stored whole, with the same words as the classic interface ("Stored whole: compression is off for this bucket.") and a link to the bucket settings for administrators. Delete, Rename, Copy To and Move To now say why they are off, in the Details pane, in the row menu and under the selection bar; the words and the rule that refuses an action come from one place, so they cannot disagree. In the Edit Rule dialog of Replication and Lifecycle, the Name help now sits under Name, and Enabled is its own box. The action that starts a rule at once is called **Run Now** everywhere: a replication rule that is off or paused no longer reads **Run Once**. The toggles that open the Buckets, Settings Sections and Documentation Pages drawers now report `aria-expanded`.
- Five defects of the upload dialog of the new interface are fixed. An account that may only write (for example `write` on `releases/uploads/*`, with no `read` and no `list`) could not upload: the check for an existing name sent a `HEAD` request, the proxy refused it with `403`, and the dialog said "You do not have permission", closed, and uploaded nothing. A refused name check now means "unknown", not "denied": the file goes out with `If-None-Match: *`, and if the proxy answers `412` (the object exists) the same question as before asks Skip Existing or Replace Existing then. An object is never replaced without that answer. Rename uses the same rule. Cancel in the "already exists" question no longer closes the Upload dialog: it returns to the dialog with the list of files unchanged. After Skip Existing, the toast and the Uploads list now name the skipped files ("1 file uploaded, 1 skipped"), and a batch where every file is skipped says so. At 390 and 820 px the dialog title stays between Cancel and Upload, a file size stays beside its name, and the buttons of a question keep each label on one line (they move to the next row when they do not fit). A touch screen no longer shows the keyboard hint of the Undo toast ("Ctrl+Z"), or any other keyboard hint of the toasts and tooltips.
- Eight defects of the Dashboard and the Objects screen are fixed (UX hunt r6). The line "With subfolders" of a folder came from an old scan and showed no age, so it disagreed with the list; it now says ≈ before each figure and how long ago the scan ran, and the bucket root shows no such line, because its sizes (and, when the bucket saves, the size on disk and the saving) come from the running counter in the "Bucket total" line. The folder menu has **Rescan Bucket** for administrators. The scan line of the Dashboard now reads "1 more bucket waits" and "3 more buckets wait", and the caption after a full scan starts with a complete sentence. **Stop Scan** now answers with a message ("Scan stopped", or "The scan already finished" when the scan ended before the click). When the proxy cannot be reached, both Dashboards keep the old figures, say that the last refresh failed, and show how old the figures are; while all is well they show "Updated <age>". The refresh choice (Off, 5 seconds, 30 seconds) is now the first block of the Dashboard and the peak memory is in its head line, because both sat at the bottom of a long page. A saving of less than one cent reads "under $0.01/mo", never "<$0.01" or "+$0.00".
- The Audit Log entries "Maintenance … start" and "… completed" of a job that an administrator started (a scan, a re-encrypt, a migrate, a backfill, a verify) now name that administrator and the client address of the request. The entries came from the worker, which had no request, so they said "admin" and "unknown" while the entry of the cancel said the real name. The job now keeps who started it, in the one place that creates every one-off job, and the Jobs page shows the same name.
- Five defects of the Dashboard and the shell of the new interface are fixed. The Dashboard took the figures of each bucket from its newest scan, so a bucket that held 305 objects showed "None saved" from a scan of one object; it now reads the running counter of the bucket, as the bucket page does, and says when the newest scan ran ("Newest scan 22m ago", and "scanned 22m ago" on each bar), so the totals and the bars agree. The Dashboard has the estimated monthly saving at the storage price (the same price list and stored choice as the classic Analytics), the bucket that saves the most, the card **Left on the Table** for buckets with compression off, and the choice of refreshing every 5 seconds, every 30 seconds or never. On a phone the ring is centred above the figures, and the contents line has a row of its own. The Main Menu now names who is signed in. An error that the proxy answered, such as a `500` with a message, shows that message (or says that the proxy hit an internal error) instead of "The proxy did not answer".
- Five more defects of the Objects screen in the new interface are fixed. The bucket sidebar now marks a public bucket (a globe and the words "Public" or "Partly public", for administrators) and has a New Bucket… link that opens the New Bucket dialog; under the path, an administrator also sees the bucket total with its share of the quota, as in the classic interface. A filter now says "Filtered" and counts "2 of 3 objects" instead of keeping the count of the whole folder. Selecting rows no longer removes the row menu column, so Size, Modified and Stored As keep their place; the Users table has the same fix. At 390 px a long bucket name no longer runs under the top-bar icons, and the last crumb of the path keeps a readable part of its name. A checkbox is now a 44 px target on a phone in every table, not only on a touch pointer.
- A bucket whose counter no scan has reconciled no longer shows "0 B" and "0 objects" while it holds objects. The counter holds only the writes since the proxy began counting, so objects that were stored before are missing from it, and a delete of such an object is clamped at zero. The new interface (Settings › Buckets, the bucket page, the Migrate Bucket dialog, the Objects sidebar) and the classic bucket total now show "Not scanned" when the counter reads zero and no scan ran, and `≈` before figures that a scan has not reconciled. The bucket page has a **Scan Bucket** button, and the classic bucket total has a scan button, to recount the bucket. The size of the bucket does not appear in the quota use text or in the Delete Bucket count until a scan has reconciled it.
- The Dashboard of the new interface no longer says "No buckets", "The buckets hold no objects yet" or "Empty" for buckets that hold objects but have no scan. It lists every bucket, shows "Not scanned" for the ones with no scan, and shows "Ready to measure your savings" with a **Scan all buckets** button (or **Scan N more buckets**, or **Rescan all**) like the classic Dashboard. The scans run one after another, and **Stop Scan** ends the queue.
- The Objects screen of the new interface is clearer in five places. On a phone, each file row shows its storage marker (Baseline, Delta or Original) under the name, because the Stored As column is hidden there. The toast after an upload or a copy offers **Open Folder** only when the target folder is not the one on screen. **Run Now** of a replication rule asks for confirmation, as it does for a lifecycle rule (the proxy has a preview only for lifecycle rules, so the replication question has no counts). **Search Bucket…** and the details of an object say "objects" and "Path" where they said "keys" and "Key". The check for an existing name before an upload or a rename now lists the exact name for an account that may list it, so a new name no longer causes a `404` response to a `HEAD` request, which the browser showed as a red console error. An account that may not list the name still uses the `HEAD` request, because a listing is empty for it even when the object exists.
- The Audit Log no longer shows a lone dash in the User column of a refused request. An entry with no user reads "Not signed in". The reason of a refused request (`missing_header`, `invalid_presigned`, `invalid_access_key`, `user_disabled`, `signature_rejected`, `replay`) shows in plain words, and the raw reason stays in the cell title and in the filter.
- The knob of a switch in the new interface now stops at the right edge of its track when the switch is on. It stopped 4 px short because the track did not count its padding in its size, so the knob moved less than the free space. The track keeps its size, and the knob now moves by the free space of the track.
- Clicking a switch, checkbox or radio row in the new interface no longer scrolls the page. The hidden input of the control sat at the edge of the page, because its row was not positioned, so a focus scrolled the whole page and the next click landed on another element. On the Dashboard, a second click on Refresh Automatically did nothing.
- Seven shell defects of the new interface are fixed. The Main Menu now has the light and dark theme control next to the interface choice. Every Settings page starts its content on the same left edge, so the column no longer jumps between Users, Groups and the other pages. A placeholder is now an italic, lighter hint (still 4.5:1 on its field in all six themes), so an example such as `mirror/releases/` no longer looks like an entered value. The sign-in screen shows the DELTAGLIDER wordmark; a failed sign-in shows its message below the field, moves nothing above it, and puts focus back in the password field. At 390 px a dropdown with a long choice moves to its own line, the longest placeholders are shorter, an identifier such as `DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT` breaks only after an underscore, and a menu opens above the bottom tab bar instead of under it.
- Three defects of the Objects screen in the new interface are fixed. **Upload…** now opens a dialog, as the classic Upload page does. In the dialog you can select files or a whole folder (the folder keeps its relative paths), edit the destination folder (the folders that exist are suggested, and a folder that does not exist is created), and check the list of files before you press **Upload**. The dialog refuses a destination with a `.` or `..` folder, and a destination that your account may not write to, before it sends anything. The question about names that already exist and the check that respects the permissions of your account (a listing when the account may list the name, else a HEAD request) work as before, and they name the destination folder. The details pane now has a **Delete** button, which is disabled in the same cases as **Delete** in the row menu and starts the same delete with Undo, and a **Tags** row that says "Not supported", because the proxy does not support object tags. A link to an object that does not exist (`?object=`) now shows a heading "Object Not Found" in both interfaces. When the link has no row in the listing, both interfaces look the name up with a listing first (for an account that may list it), so the browser console no longer logs a `404` for the HEAD request.
- Nine defects of the classic and the new interface are fixed (UX hunt r15). Warning text, such as "Attempts: 3" in the classic Event Log, now reaches a contrast of 4.5:1 in every theme. A table that scrolls sideways at 200% zoom (the Audit log, the request trace, the bucket key YAML, a file preview) now takes keyboard focus and has a name. The filter of the classic Audit log shows its whole placeholder at 320 px. The title of a classic rule drawer is cut inside the drawer, also for a name of 400 characters. The Import YAML dialog shows an error once, and its warnings are plain sentences. The result of a **Config only** restore is one sentence in both interfaces. An object key in the new Event Log breaks only after a slash. A button with only an icon shows its name as a tooltip in the classic interface. Texts that did not follow the plain-English style of the rest of the interface (long dashes, contractions, "e.g.", "via", perfect tenses) are rewritten, and a test now checks new texts.
- A failed filter preview in a classic rule drawer now says the reason in plain words ("The preview failed. Bucket abc does not exist."). Before, it showed the status code and the error kind (`(404) [not_found]`). Every error text of the classic interface now comes from one function, and a source test refuses a raw error message on screen.
- Every icon-only link and every pager arrow (**Previous Page**, **Next Page**, **Previous 5 Pages**, **Next 5 Pages**) now shows its name as a tooltip in the classic interface. The **Home** link of the breadcrumb, the collapsed parent folder, the expand arrow of a table row, the scan button of the bucket size and the **Clear the search** button of the docs had none or a text that was not their name. A source test and a browser test over every classic admin page keep it so.
- The classic Upload page now has one heading for an account with no bucket and for an account with no write permission. Before, it showed only a message.
- The **Add Destination** dialog of the new interface no longer shows an error for a header row that nobody typed in. Such a row is not saved. A value with no header name says "enter a header name".
- A job-level failure in the classic Failures list now shows the bucket and "the whole job", as the new interface does. Before, it showed `ghost/(job-level)`.
- The **New job** menu and the failure buttons of the classic Jobs page no longer use a long dash. The remaining placeholders with "e.g." and the text "via" in the classic interface use plain words, and a source test refuses both.
- The message of a lost answer on the Delivery page now reads "The proxy did not answer, so it is not known whether the change was saved."
- UI fixes (UX hunt r24). The tick dialog **Stored Objects Not Served** now opens over every other dialog, and a confirm that waits on the write closes first (before, the classic **Remove backend** confirm stayed on top of the ticks). The classic **Import settings YAML** and **Import full IAM YAML** dialogs show the result (saved, restart needed, warnings) and reload the page when they close. After **Check YAML** or **Validate** with a tick list, focus moves to the first tick. A selected table row in the classic dark theme keeps its secondary text at 4.5:1 contrast. The tick rows have room below the text, and a row no longer holds one pair of parentheses after another. At 360 px the new import dialog keeps its title on a line of its own, and the classic tick list uses the full width. Both interfaces show **The proxy does not answer** when requests fail and a probe fails too, and remove it on the next answer. The lists of both interfaces ask for `encoding-type=url` and decode the keys, so a folder that holds a key with a control character lists again.

## v2.4.0 — 2026-12-19

### Upgrade notes

Read these before you start the new binary. The details of each break are in the sections below.

1. **Stop every instance that shares a `config_sync_bucket`, upgrade all of them, then start them.** The config DB moves to schema v30, which releases 2.2 and 2.3 refuse, so the sync between this release and 2.2.x or 2.3.x peers ends.
2. **Let every one-off job finish, or cancel it, on the old release.** The jobs database moves to schema v2 at the first start, and the start is refused while a re-encrypt, migrate, metadata-backfill or delete job is queued, running or cancelling in the old file. The conversion keeps each rule (pause flag, next due time, lifetime counters) and drops the run history, the failure lists and the resume cursors, so the next run of each rule walks from the start.
3. **Expect `deltaglider_usage.db` to disappear.** The first start copies its usage counters into the jobs database and deletes the file.
4. **Copy `deltaglider_config.db` and `deltaglider_jobs.db` while the proxy is stopped.** An older release refuses both files after the upgrade, so a rollback starts from those copies.
5. **Run `deltaglider_proxy config lint <file>` with the new binary.** A config in the flat shape, with `storage.backend`, or with the old event delivery fields no longer loads; the command prints the converted document.
6. **Change the scripts that call removed admin requests or the `deltaglider_proxy s3` commands** (lists below). See [How to upgrade](docs/product/how-to/upgrade.md#scripts-that-start-jobs-or-read-usage-next-release).
7. **Rewrite every IAM Allow rule with a negated condition on `s3:prefix`, `s3:delimiter` or `s3:max-keys`.** The new release refuses such a rule, and a stored one grants nothing. See [How to upgrade](docs/product/how-to/upgrade.md#iam-conditions-on-a-key-that-the-request-does-not-have-next-release).
8. **Update the webhook receivers of event delivery.** The body is now `deltaglider.event.v2` and holds no delivery state; a receiver that checks the schema id, or reads `attempts`, `status` or `last_error`, must change.
9. **Change the scripts that trace requests or follow the log stream.** `authenticated` (trace body, query and `admission trace --authenticated`) is gone and an unknown trace field answers `400`; the stream event `lagged` is now `gap`; a validate of a change that leaves the proxy without authentication answers `422`.
10. **Let the credentials of the `config_sync_bucket` list the bucket.** Pauses and kills of rules now travel through it below `_dgp/control/`. An instance that cannot list the bucket starts no replication or lifecycle rule.
11. **After the upgrade of every instance, check the witness status of each one, then delete `_dgp/encryption/intent.json` in the sync bucket.** The encryption witness entries are signed now and live in `_dgp/encryption/intent-v2.json`. The new release never reads the old object: an instance with no saved state writes its own config as the entries. Before a rollback, delete the old object, and after the next upgrade run `witness publish` for each storage that changed. See [How to upgrade](docs/product/how-to/upgrade.md#the-encryption-witness-is-signed-next-release).
12. **Check that every filesystem data directory holds files, or create an empty `.dg-root` file in it.** The new release refuses an empty data directory without that file when the directory is on the same disk as its parent directory, and when every backend is refused it does not start. An empty bind-mounted data directory on the same disk as its parent is refused too: create `.dg-root` in it on the host before you start. The Docker image does not ship the file; the default data directory `/data/data` is created at the first start. See [Configuration](docs/product/reference/configuration.md#the-data-directory-marker).

### Breaking changes

Each item names the replacement. The sections below have the details.

**Config file**

- The flat config shape (fields at the root) → the sectioned document (`admission`, `access`, `storage`, `advanced`); `config lint` converts it.
- `storage.backend` and `storage.backend_encryption` → an entry `name: default` of `storage.backends` with its own `encryption`; `config lint` converts it.
- The shorthand (`storage.filesystem:` / `storage.s3:`) beside `storage.backends`, or with an encryption block → one form only; encryption goes on a `storage.backends` entry.
- The sync bucket on an S3 `storage.backend` → a `backend:` route under `storage.buckets.<sync bucket>`, else `default_backend`.
- `advanced.event_delivery.webhook_url`, `webhook_urls`, `webhook_headers`, `format` and every `slack_*` field → entries of `advanced.event_delivery.destinations`; `config lint` converts them.
- Admission predicate `config_flag` → none (it never matched); delete it.
- Admission predicate `source_ip` → `source_ip_list` with one entry.
- An admission block with `action: allow-anonymous` and `match.authenticated: true` → refused at load and apply. The rules run before the signature check, so such a block admitted any request with an `Authorization` header, valid or not, as the anonymous user. Remove `authenticated`, or set it to `false`.
- Lifecycle action `type: archive` → `type: transition`.
- The default `exclude_globs: [".deltaglider/**"]` of replication and lifecycle rules → an empty default; a rule never selects a key below `.deltaglider/`.

**Admin API**

- `PUT /_/api/admin/config` → `PUT /_/api/admin/config/section/<name>` (merge patch) or `POST /_/api/admin/config/apply`.
- The single-backend fields of `GET /_/api/admin/config` (`backend_type`, `backend_path`, `backend_endpoint`, `backend_region`, `backend_force_path_style`, `backend_has_credentials`, `tainted_fields`, `backends[].is_synthesized`) → the `backends` list.
- `POST /_/api/admin/objects/delete`, `/objects/copy`, `/objects/move`, `/objects/delete-jobs`, `/objects/delete-jobs/:id/cancel` → `POST /_/api/admin/jobs` with the kind `delete`, `copy` or `move`; `GET` and `POST …/cancel` on `/_/api/admin/objects/jobs/:id`.
- `POST /_/api/admin/jobs/reencrypt`, `/jobs/backfill-metadata`, `/buckets/:bucket/migrate` → `POST /_/api/admin/jobs` with the kind `reencrypt`, `backfill-metadata` or `migrate` and the old body as `params`.
- `POST /_/api/admin/jobs/replication:<rule>/verify`, `…/verify/cancel` and the rule action `verify` → `POST /_/api/admin/jobs` with the kind `verify`; stop it with `POST /_/api/admin/jobs/maintenance:<n>/cancel`.
- `POST /_/api/admin/diagnostics/scan/start`, `/scan/stop`, `GET /scan/stream`, `DELETE /diagnostics/scan`, `POST /diagnostics/delta-efficiency/scan`, `POST /usage/scan`, `POST /usage/refresh` → `POST /_/api/admin/jobs` with the kind `scan` (`"what": "delta_efficiency"` for compression health).
- `GET /_/api/admin/usage/buckets`, `/usage/bucket/:bucket`, `/usage?prefix=`, `/deltaspace/savings`, `/diagnostics/scan/status` → `GET /_/api/admin/usage` and `GET /_/api/admin/usage/<bucket>?prefix=<folder>`.
- `GET /_/api/admin/diagnostics/delta-efficiency` no longer starts a scan; the statuses `scan_started` and `scan_already_running` → `idle` and a `scan` job.
- `GET /_/api/admin/iam/version`, `/ext-auth/version`, `/jobs/parity-version`, `/jobs/replication-event-version` → `GET /_/api/admin/versions`; `/usage-scan-version` and `/jobs/replication-run-version` → the run of the scan job.
- The run status words `succeeded`, `completed_with_errors` and `stopped` → `completed` (with a failure count) and `deferred`; the field `status_raw` is gone; audit actions that ended in `_completed_with_errors` end in `_completed`.
- The `cursor` of `GET /_/api/admin/jobs/runs` from an older release → start again from the first page.
- The lifecycle row field `detail.live` → `progress` and the run row.
- `POST /_/api/admin/jobs/<rule>/kill` without a run → `?run_id=<run>` is required (`400` without it); take `run_id` from the job row. The answer field `instance_local` is gone.
- The `origin` of a run: a delete, copy or move job that a client other than the file browser started is `api` (it was `file-browser` or `admin`), and the new values `quota`, `boot`, `config` and `unknown` name starts that read `admin`.
- A config write that removes or renames a rule whose run is in progress was accepted → `409`. A write that edits or switches off such a rule stops its run with the status `deferred`.
- A config write that removes a key of a backend was accepted → refused (`422`), as for a bucket. The key that a backend writes with never leaves in one step: set the new key (or `mode: none`) and leave `legacy_key` out, so that the old key moves to `legacy_key`. The legacy key leaves only when the request carries `X-DGP-Confirm-Key-Removal: <key id>` (`config apply --confirm-key-removal <key id>`). A key counts as kept when the new block holds the same key, under any id. A key value that changes under the same id is never confirmable: give the new key its own id. `GET /_/api/admin/backends` shows `encryption.legacy_key_id`.
- The bucket status field `deletes` of `GET /_/api/admin/jobs/bucket/:bucket` → `bulk` (only the jobs that the session may stop).
- A copy or move answer with counts, `skipped_items` and per-item reasons → `202` with a job id; counts in `objects_skipped` of the job.
- The audit actions `bulk_copy` and `bulk_move` → `bulk_copy_job_started` and `bulk_move_job_started`.
- A verify start while a verify of the rule runs answered `202` → `409`; verify status `done` → `completed`.
- `secrets.json` of a backup with `storage` and `backend_encryption` → `storage_backends.default` and `backend_encryption_named.default`; event secrets → `event_destinations`.
- The `url` of a webhook destination in the export and the section GET → `__redacted__`, as for a Slack URL; the diff of an apply shows a fingerprint (`fp:…`); an unchanged round trip keeps the saved URL.
- A config write that changes the `type` or the `url` of a destination and leaves a secret of that destination masked → refused with the field and the reason (it put the saved value back); type the secret again in the same write.
- The field `authenticated` of `POST /_/api/admin/config/trace` and of its query string → a request header: `headers` with an `Authorization` header (or a presigned query) makes the request signed, and `user_id` traces it as signed by an IAM user. A trace request with a field that the proxy does not know answers `400`, so a script that still sends `authenticated` fails; a `user_id` together with an `Authorization` header or a presigned query answers `400`.
- The answer of the trace gets `outcome` (`{stage, status, reason}`), and `resolved.source_ip` is always set (the caller's address when the request gives none). It was absent without `source_ip`.
- `POST /_/api/admin/config/validate` and `POST /_/api/admin/config/section/<name>/validate` answered `200` for a change that leaves the proxy without authentication → `422`, the same refusal as the apply.
- The `lagged` event of `GET /_/api/admin/logs/stream` → the event `gap` with `{"from_seq", "to_seq"}`, sent only when the ring dropped lines that the stream did not send.
- `GET /_/api/admin/logs` and `/logs/stream` with a `level` that is not a level name were accepted and ignored → `400`.
- `GET /_/api/admin/audit` also answers `login_failed`, `replay_rejected`, `public_read` and the refusals of S3 requests (each S3 event is `traffic`, whoever signed it); a script that counts the entries must expect them. Every entry has `class` (`record` or `traffic`), and an entry can carry an `extra` object. `limit` goes up to the size of both rings (twice `DGP_AUDIT_RING_SIZE`).
- `GET /_/api/admin/logs` answers `boot_id`, and `GET /_/api/admin/logs/stream` sends the event `hello` first on every connection; a script that reads the first event of the stream as a log line must skip it. A replay sends at most the newest 2000 matching lines.
- A credential with an empty or blank secret access key, or with a secret that holds `${env:…}` text, is refused everywhere a secret is stored: `POST /_/api/admin/users`, a key rotation, the declarative IAM apply (`400` or an apply error that names the user). A stored user with such a secret cannot sign requests, and `GET /_/api/admin/users` marks it with `needs_new_secret: true`. Enabling such a user without a new secret in the same request answers `400` (`needs_new_secret`).
- An IAM restore imports a user whose backup holds no usable secret (a backup of keys that came from `${env:…}` references holds none) as disabled, with no secret. The answer names these users in `users_need_secret`. Set a new secret for each one, then enable it. A restore whose users all lack a usable secret counts as a restore with no user.
- A bootstrap `secret_access_key` that holds `${env:…}` text is no credential, as an empty one already was. A secret with no visible character (only spaces, zero-width or other invisible characters) counts as blank. An OIDC provider with a blank `client_secret` is skipped, as one with none.
- A zip backup whose config sets `access.iam_mode: declarative`, restored onto an instance in GUI mode, applies the `access.iam_users` of that config right after its IAM part, in the same step. Users whose secret comes from `${env:…}` references can sign at once, and `users_need_secret` names only the users that still have no usable secret; the answer then has `declarative_iam: true`. When those users do not apply on top of the restored users, the restore is rolled back and answers `409` with the reason. (`POST /_/api/admin/backup` is refused while the running config is declarative.)
- An IAM restore or a user delete that leaves no enabled user with a usable secret is refused (`409`) when the instance has a working credential before it. A disabled user, or a user with no usable secret, counts as no credential. On an instance that has only the bootstrap pair, a restore that leaves users stores the pair as an admin user in the same step (`legacy-admin`, or `legacy-admin-2` when a restored user has that name); the answer names it in `bootstrap_user`, and the restore summary shows it.
- `GET /_/api/admin/encryption-witness`: each mismatch has `reason` (`differs`, `unauthenticated`, `rolled_back`); `published` and `set_by` are there only for `differs` and an entry that verified (a script that reads `published` of every mismatch must check for it); the answer has `previous_key_entries`, and `state_error` while the node cannot save its floor file (`encryption-witness.json`).
- `GET /_/api/admin/session/s3-credentials` answers `204` with no body, no longer `404`, when the session holds no S3 keys. A script that treats `404` as "no keys" must also accept `204`.

**Log output**

- The stdout line `AUDIT | action=login_failed`, `replay_rejected` or `public_read` has the field order of every other audit line: `action | user | target | ip | ua | bucket | path`, then the extra fields. `public_read` was `action | user | bucket | matched_block | ip | method`; it now has `target=` and `path=` (empty), `ua=`, and `matched_block` and `method` at the end. Values are cleaned (`|` and line breaks are escaped, a value is cut at 2048 bytes). `login_failed` and `replay_rejected` keep their field order but now clean their values. A parser of the old `public_read` line must change.
- These lines come from the log target `deltaglider_proxy::audit`, which stays at `INFO` under a quieter log level. At `deltaglider_proxy=warn` they were hidden; they now appear.

**Command line**

- `admission trace --authenticated` → `--header 'Authorization: …'` (repeatable `--header NAME:VALUE`), or `--user-id`. The flag is gone, so a script that passes it fails. New flags: `--source-ip` and `--form-key`.
- `deltaglider_proxy s3 cp`, `sync`, `rm`, `ls`, `stats`, `verify`, `migrate`, `purge`, `get-bucket-acl`, `put-bucket-acl` → any S3 client against the proxy, and the migrate job; `s3 …` now exits with code `2`, and the exit codes `8`, `9` and `10` are gone.
- `--set-admin-password` → `--set-bootstrap-password`.

**Environment variables**

- `DGP_REFERENCE_SCAN_LIMIT` → none (a scan job counts every baseline); the proxy ignores it.
- `DGP_USAGE_CACHE_TTL_SECS` now means: the snapshot age after which a quota check starts a `scan` job (it was the lifetime of a cached prefix-usage scan result).
- `DGP_DATA_DIR`, `DGP_S3_ENDPOINT` and `DGP_S3_REGION` → they replace the definition of the backend named `default`, and are ignored with a warning when no backend has that name.
- `DGP_LOG_RING_SIZE` above `100000` → reads as `100000`.
- `DGP_AUDIT_RING_SIZE` above `100000` → reads as `100000`.
- `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES` default 64 MiB → `auto`: a quarter of the spool budget, at most 4 GiB. A multipart upload between 64 MiB and that limit now tries a delta at Complete, so the Complete costs more CPU time. Set `67108864` for the old behaviour.
- `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES`, `DGP_MULTIPART_RELAY_UPLOAD_MAX_BYTES`, `DGP_MULTIPART_TOTAL_MAX_BYTES` and `DGP_REFERENCE_CACHE_MAX_BYTES` accept the word `auto`. It means the same as leaving the variable unset.
- `DGP_CODEC_ABSOLUTE_SECS` default 7200 → `0` (off). Only the stall rule (`DGP_CODEC_STALL_SECS`) ends a streaming xdelta3 operation. Set a number of seconds to bring the ceiling back. `0` was read as `1` before; it now means off.
- `advanced.max_passthrough_object_size` / `DGP_MAX_PASSTHROUGH_OBJECT_SIZE` default 64 GiB → `auto`: the higher of 64 GiB and `max_object_size`. The value is never lower than before.
- `replication.object_timeout` default `30m` → `auto`: no total for one copy; a copy ends when its stream stalls. A lifecycle transition copy has no total either. Set `30m` for the old behaviour; `0s` still means no limit. A value that is neither `auto` nor a duration is now a config warning.
- A junk value of an env-only setting warns once for each config load (it warned at each read); `DGP_LOG_RING_LEVEL` applies from the first config load.

**Databases and upgrade**

- Config DB schema v29 → v30: the empty job tables are dropped; releases 2.2 and 2.3 refuse a v30 file and a v30 synced copy, so the sync with them ends.
- Jobs DB schema v1 → v2: run history, failure lists and cursors are dropped; the start is refused while an old one-off job is active.
- `deltaglider_usage.db` → the table `census` of `deltaglider_jobs.db` (converted once, then deleted).
- The scan result files in `.deltaglider_scans/` and the jobs-DB table `replication_parity` → the tables `census_prefix`, `scan_results` and `verify_results` of the jobs DB; old results are gone, so scan and verify again, and remove `.deltaglider_scans/` by hand.
- Without the jobs database (no key opens the config DB): no usage counters, no quota enforcement, no lifecycle runs, and `503` for verify and scan starts.
- The relay directory `deltaglider-mpu-relay` of releases before 2.3 → no longer swept; remove it by hand.

**Behaviour**

- A webhook destination skips folder markers and the proxy's own files; the delivery endpoint id is a hash of the destination name, so a row that waits for a retry at the upgrade can post once more.
- A config with Slack and webhook destinations posts one row at a time; two destinations with one receiver get one post.
- A requeue of a failed event kept its used attempts → it sets `attempts` to 0, so the event gets all of `max_attempts` again. Both requeue requests write the audit action `event_outbox_requeue`.
- Failed events aged out by the time of the write that made them → by the time at which they failed.
- The `ETag` of `GET /_/api/admin/config/section/advanced` was one hash → one hash for each field. Send it back unchanged in `If-Match`; a script that compares it with the hash of the whole section must change.
- A lifecycle rule acts on a client object named `.deltaglider` at the bucket root; the filter preview counts folder markers as `internal`.
- A form `POST` checks a maintenance job and the backend health before the `replication_target_only` marker and the disk, so some refusals change status code.
- A bulk copy or move into (or a move out of) a bucket with a closed backend gets `503` with `reason: "backend-unavailable"` before it starts.
- Lifecycle rules and bucket jobs take the shared lease, so they run on one instance at a time; a lifecycle rule delete is refused while a run of the rule is active.
- A copy or move runs on the server and goes on without the browser tab; a user without admin rights gets `404` for another user's job.
- A lifecycle run whose cursor the storage refuses starts again at the top of its prefix in the same run; a delete job retries a short-lived listing error in place.
- Outbound HTTPS (webhook, Slack, OIDC) trusts the system certificate store.
- The webhook body `deltaglider.event.v1` (the whole outbox row) → `{"schema": "deltaglider.event.v2", "event": {id, kind, bucket, key, source, occurred_at, payload}}`. The fields `status`, `attempts`, `next_attempt_at`, `claimed_by`, `claimed_at`, `delivered_at`, `last_error` and `created_at` are gone, because `last_error` could name the host or the Slack channel of another destination; read the delivery state from `GET /_/api/admin/event-outbox`.
- The payload fields `source_bucket`, `source_key`, `source_storage_type`, `destination_bucket` and `destination_key` of the events `ObjectCopied`, `ReplicationObjectCopied` and `LifecycleTransitioned` → removed from every webhook body. `bucket` and `key` of the event name the object at the destination; `GET /_/api/admin/event-outbox` still shows the source.
- A request with more than one `Authorization` header gets `501 NotImplemented`, as on AWS, before the admission rules run (it got `403 SignatureDoesNotMatch`, or the answer of a matching rule).
- The proxy takes `s3s` from a pinned git revision of its upstream repository until the first release after 0.17.0. The S3 answers below follow from it.
- A `Range` header that AWS ignores (`bytes=abc`, a list of ranges, `bytes=5-2`, `BYTES=0-5`, another unit, a number above 2^63-1) → the whole object with `200` (it was `400`). `If-Modified-Since` and `If-Unmodified-Since` with a date that is not a valid HTTP date (also ISO 8601 and epoch seconds) → ignored, `200` (it was `400`); the RFC 850 and asctime forms are read.
- `If-Match` and `If-None-Match` with a list of entity tags (`"a", "b"`) → each tag is compared, on GET, HEAD, PutObject and CopyObject; before, a list matched nothing.
- A SigV4 request must sign the `host` header → `403 AccessDenied` when it does not. A presigned request must not also have an `Authorization` header → `400 InvalidArgument`. A second `Host` header → `400`.
- A SigV4 region must have 1 to 64 characters from `a-z`, `0-9` and `-` → `400 AuthorizationHeaderMalformed` otherwise.
- A presigned `PUT` may be signed over the real payload hash (it got `403 SignatureDoesNotMatch`).
- An aws-chunked body that ends before its last chunk, or that has another length than `x-amz-decoded-content-length`, → `400 IncompleteBody` (the first was stored, the second gave `500`); a bad trailer → `400 MalformedTrailerError`. A body with `STREAMING-UNSIGNED-PAYLOAD-TRAILER` and no credentials is decoded once.
- The header `x-s3s-payload-length` is no longer read.
- A signed aws-chunked chunk may hold at most 16 MiB (it was 256 MiB); the AWS SDKs sign chunks of 64 to 128 KiB.
- A `PutObject` or `UploadPart` request with neither `Content-Length` nor `Transfer-Encoding` → `411 MissingContentLength`, as on AWS (an empty body must send `Content-Length: 0`).
- A warning or refusal about an event destination URL names its YAML path and the reason, never the URL or its host; the Slack bot-token log line names the destination, not the channel. The `label` of a delivery in `GET /_/api/admin/event-outbox` is the type and the name of the destination (it showed the scheme, the host and the Slack channel), and each stored delivery error starts with that label and shows every URL as `<url>`. The same answer has the new field `needs_allow_local`, the names of the destinations whose URL needs `allow_local`. A refused URL that the running config already held counts as pre-existing only under the same destination name (it matched the URL text alone).
- A request with an `x-id` query parameter for another operation gets `InvalidRequest`; a SigV4 request signed for a service other than `s3` or `sts` gets `NotImplemented`.
- The **Storage used** card and the bucket scan card are gone; the Analytics view has one **Storage and savings** list.
- An IAM Allow rule with a negated operator (`StringNotLike`, `StringNotEquals`, `NumericNotEquals`, `ArnNotLike`, `NotIpAddress`, … and their `IfExists` forms) on `s3:prefix`, `s3:delimiter` or `s3:max-keys` → a positive condition (`StringLike` with the prefixes to allow), or the negated condition in a Deny rule; the save refuses the rule, and a stored one grants nothing.
- A negated IAM operator is true when the request has no value for its key (it was false; AWS rule) → check each Deny rule with a negated condition, because it now also applies to requests without the key.
- A Deny on `list` with a condition on `s3:prefix` is checked against each name of a filtered listing as the prefix → a positive condition such as `StringLike` `"secret/*"` now also hides the matching names.
- A policy variable that the request cannot fill matches nothing (it was empty text) → no change for `${iam:username}` and `${iam:access_key_id}`, which the proxy fills.
- A positive `ForAllValues:` operator, and a text operator on `s3:max-keys`, are refused at save → the operator without `ForAllValues:`, and a `Numeric` operator; a stored rule with one is contained.
- The encryption witness object `_dgp/encryption/intent.json` → `_dgp/encryption/intent-v2.json`, with a signature on each entry (key from `DGP_CONFIG_DB_KEY`), a counter `set_at` that only goes up, and a signed marker for a removed entry. An instance that has seen the new object never reads the old one again. An entry that was edited, moved, copied from another cluster or rolled back makes the instance refuse writes to that storage, as a mismatch does.
- The `503 SlowDown` text of a refused write (encryption witness) is fixed; the details (storage, key ids, instances) are in the admin status and the log.
- A filesystem data directory is served only when it holds an empty `.dg-root` file. The proxy writes the file into a data directory that it creates, into one that holds files or folders, and into an empty mount point. An empty directory on the same disk as its parent directory → refused: its backend answers `503` (CreateBucket of a new name too, because the directory can be an unmounted volume that holds the name), and the log has one line that names the file to create. When every backend is refused or unreachable at start, the default `DGP_BOOT_BACKEND_PROBE=enforce` stops the start with exit code 1. A refused backend serves as soon as the file is there, with no restart and no config apply. When the file disappears while the proxy runs, a request that finds a bucket or an object missing gets `503`, not `404`, and a config apply does not adopt or create that directory again. In Docker, a new volume works with no change: the default data directory `/data/data` does not exist at the first start, so the proxy creates it with the file, and a volume mounted at the data directory is an empty mount point, which the proxy adopts.

### Removed (breaking)

- **The config DB moves to schema v30, and the sync with releases 2.2 and 2.3 ends.** Schema v29 kept empty copies of the job tables (`event_outbox`, `event_deliveries`, `listener_cursors`, `replication_*`, `lifecycle_*`, `maintenance_*`) so that a 2.2.x peer still found them in a synced copy. Since 2.2.4 no release reads or writes them. The proxy now deletes those 14 tables in one transaction when it opens a v29 file: the live database, a copy that it downloads from the sync bucket (on its temporary file, before the merge), and the merge base `.sync-base`. A table that still holds rows is deleted too, and the start logs the row count. A v29 copy in the sync bucket is therefore merged as before, but the copy that this release uploads is v30, and a 2.2.x or 2.3.x instance refuses it as a copy from a newer release: it keeps its own database and does not see the IAM changes of the other instances. A config DB below v29 is still refused (`SchemaTooOld`, open it with 2.2.3 first), and so is a copy below v29. **Upgrade note:** stop every instance that shares the sync bucket, upgrade all of them, and start them. Copy `deltaglider_config.db` before the upgrade, because an older release refuses the v30 file. See [How to upgrade](docs/product/how-to/upgrade.md#upgrade-every-instance-at-the-same-time-config-db-schema-v30-next-release).
- **The flat config shape no longer loads.** Earlier releases also loaded a config file with its fields at the root of the document, such as `listen_addr:`, `backend:` or `buckets:`. Only the sectioned document (`admission`, `access`, `storage`, `advanced`) loads now. A file with a field at the root fails to load, and the error names each field and the section that it belongs in (for example, `listen_addr` goes to `advanced.listen_addr`, and `admission_blocks` goes to `admission.blocks`). The admin API refuses such a document in an apply in the same way. **Upgrade note:** run `deltaglider_proxy config lint <file>` with the new binary. On a flat file, the command prints the converted document on standard output, with every `${env:NAME}` reference kept but without the comments.
- **`storage.backend` and `storage.backend_encryption` are removed; every backend is an entry of `storage.backends`.** A file with either field fails to load, and the error says to write the backend as the entry `name: default` of `storage.backends`, with its encryption as the `encryption` of that entry. `deltaglider_proxy config lint <file>` prints the converted document. The name `default` keeps the storage identity of the old single backend, so reference locks, key ids, conversion markers and the capability cache stay the same. The shorthand (`storage.filesystem:` or `storage.s3:` with its companion fields) still loads, as one backend named `default`, but it can no longer carry an encryption block. **Upgrade note:** see [One list of backends](docs/product/how-to/upgrade.md#one-list-of-backends-next-release).
- **The shorthand beside `storage.backends` is an error.** Earlier releases ignored the shorthand when the list had an entry. The file now fails to load with an error that says to pick one form.
- **The sync bucket finds its backend like any other bucket.** Earlier releases put `advanced.config_sync_bucket` on an S3 `storage.backend` even when `storage.backends` had entries. Now a `backend:` route under `storage.buckets.<sync bucket>` names the backend, otherwise `default_backend` hosts it. `config lint` refuses to convert a file with `storage.backend` beside `storage.backends`, and the error says how to keep the sync backend.
- **`DGP_DATA_DIR`, `DGP_S3_ENDPOINT` and `DGP_S3_REGION` replace the definition of the backend named `default`.** When no backend has that name, the proxy ignores them and prints a warning at start. `DGP_ENCRYPTION_KEY` and `DGP_SSE_KMS_KEY_ID` set the encryption of that backend, as before.
- **`GET /_/api/admin/config` no longer has the fields of the single backend.** The fields `backend_type`, `backend_path`, `backend_endpoint`, `backend_region`, `backend_force_path_style` and `backend_has_credentials` are gone, and the entries of `backends` no longer have `is_synthesized`. Read the backend from the `backends` list.
- **`PUT /_/api/admin/config` is removed.** The field-level update took a flat JSON body and skipped the checks that the other config writes run. Send the change as a section update (`PUT /_/api/admin/config/section/<name>`, an RFC 7396 merge patch) or as a full-document apply instead. For example, `{"max_delta_ratio": 0.5}` goes to `PUT /_/api/admin/config/section/advanced`, and `{"bucket_policies": {...}}` becomes `{"buckets": {...}}` on `PUT /_/api/admin/config/section/storage`. A request to the old endpoint answers `405 Method Not Allowed`. `GET /_/api/admin/config` stays, but it no longer has the field `tainted_fields`.
- **A backup with the single-backend secrets is refused.** `secrets.json` no longer has the fields `storage` and `backend_encryption`. A restore of a backup that has them fails, because the proxy would lose the key of the encrypted objects, and the error names the replacements `storage_backends.default` and `backend_encryption_named.default`. The upgrade guide says how to change such a backup.
- **Event delivery sends to a list of destinations.** The fields `webhook_url`, `webhook_urls`, `webhook_headers`, `format` and every `slack_*` field of `advanced.event_delivery` are removed. Each receiver is now one entry of `advanced.event_delivery.destinations`, with a unique `name`, a `type` (`webhook` or `slack`), its own URL or Slack channel and token, the event kinds it gets (`events`) and the objects it gets (`select`: `bucket`, `prefix`, `include`, `exclude`, the same selector that replication and lifecycle rules use). So one config can now send raw JSON to a webhook and messages to Slack, and each destination has its own filter. A file with a removed field fails to load, and the error names `destinations`. `deltaglider_proxy config lint <file>` prints the converted document: one webhook destination for each webhook URL with the old headers, one Slack destination for each Incoming Webhook URL, one for the bot channel, and one for each Slack route, each with the old event kinds and globs. A converted file sends the same requests for the same events, with the differences that follow:
  - **A webhook destination skips folder markers and the files of the proxy itself**, as Slack already did. Before, raw delivery also posted the events of `folder/` keys, of `reference.bin`, of `*.delta` keys and of keys below `.deltaglider/`. The row of such an event is now marked delivered with no post.
  - **The delivery log knows a destination by its name.** The endpoint id in `event_deliveries` is now a hash of the destination name (it was a hash of the position and the origin of the URL, or of the Slack channel). A row that is waiting for a retry when you upgrade can therefore post once more to a receiver that already accepted it. The `label` of a delivery now names the destination, for example `webhook audit: https://events.example.com/<redacted>`.
  - **A config with Slack and webhook destinations posts one row at a time**, because Slack needs the messages in order. A config with webhook destinations only still posts up to 8 rows at the same time.
  - **Two destinations that post to the same receiver get one post.** The same URL, or the same Slack channel, counts as one receiver, and the first destination in the list sends the post.
  - **A Slack route with `prefix_globs` beside `slack_include_globs` does not convert.** The old filter posted only an event whose key matched both glob lists, and a destination has one include list. `config lint` refuses such a file and names the route, so write that destination by hand.
  - **The secrets of a destination are kept by its name.** The export and the admin UI mask the `url` of every destination (a webhook URL too, because its path, query or user part can hold a token), the `bot_token` and every header value of a webhook destination. A config write puts a mask back from the saved destination with the same name and field, so you can reorder, add and remove destinations. A mask under a new or renamed destination is refused, and so is a mask of a destination whose `type` or `url` changes: a saved secret never goes to another address. A mask under a name that two destinations share is refused too, because it has no single saved value.
  - **`secrets.json` of a backup holds the event secrets as `event_destinations`**, by destination name and field. A backup from an older release with event delivery holds the removed fields in its config, so its restore fails with the same load error. Convert the config of such a backup with `config lint` before you restore it.
  - **A broken destination is skipped.** A destination with no URL or channel, a bad selector, a header on a Slack destination or a duplicate name is a warning at startup, and the proxy delivers to the other destinations. A config apply that changes the destination list refuses it.

### Changed

- **The Dashboard of the new interface (`?ui=next`) is visual.** A card shows the saved share of all buckets as a ring, with the saved, stored and original sizes beside it. Four tiles show the request rate, the average latency, the server errors and the cache hit rate, each with a line of the last minutes. Until the page has two samples, which takes about two seconds because the first samples come one second apart, each tile shows its figure since the proxy started. A proxy that has answered no request shows one sentence that says so, in place of empty tiles and charts. When no bucket saves space yet, the ring is a thin empty circle with the reason in a sentence, never a grey "0.0%". Each bucket has a bar that stands for its original size (100%), split into the stored part and the saved part, so every bar compares the shares the same way. The used space of each disk has a bar with the disk level in words (Low, High, Critical), and the disks that the spool, the data directory and a filesystem backend share have one bar named "Shared disk" with the number of roles, and the roles are in its tooltip and its screen-reader text. The traffic shows as stacked areas of successful requests, client errors and server errors per second. The latency and the compression ratios show as histograms, the backends as chips with their state in words, and the five newest jobs as links. The exact figures stay in groups below the cards. Every chart has its values in text, so colour is never the only signal, and the cards stack in one column on a phone. The kit gains the cards, the ring, the sparkline, the split bars, the histogram and the status chips, so other pages can use them. In the default style the new interface turns off the optical sizes of Inter and the negative letter spacing of its bold headings, because the display cut of Inter crowded the letters of bold headings and figures.
- **The new interface (`?ui=next`) uses Inter, the face that GNOME's Adwaita Sans is based on.** It used Manrope with extra word spacing, which made the text wide and gappy. Inter is bundled with its optical-size axis, so the interface still works without internet access. Page titles and empty-state titles are 24 px and extra bold, dialog titles are extra bold, captions have more line spacing, and the groups of a page are 24 px apart. Headings follow the face of the theme style (the Fraunces serif in Editorial, Trebuchet in Windows XP). The classic interface keeps Manrope. In the Settings sidebar, a group title is a dimmed capital caption that sits left of its indented pages, a hairline and 28 px separate the groups, and the current page is marked by its fill only, so a title and a page no longer look alike.
- **The trace follows the live request path.** `POST /_/api/admin/config/trace` and `admission trace` used to run only the admission rules. They now run the same steps as a real request, in the same order: the CORS answer for `OPTIONS`, the `HEAD /` probe, the input limits, the request rules, the authentication mode (open access, bootstrap, IAM, a locked config DB), the signature and the identity, the IAM policy, the refusals of an anonymous `HeadBucket`, `?location`, `?versions` and `?acl`, the anonymous listings, and the browser form upload (its declared length, its boundary and its key). The answer has `outcome` with the `stage`, the `status` and the `reason`; `status` is `null` when the trace cannot know the answer (the request reaches the operation, or it has a signature that the trace cannot verify). The request has the new fields `headers` and `form_key`. The trace does not model the source of a copy, the keys of a batch delete, lockouts, replay rejection, the maintenance, backend-health and write gates, or the answer of the operation itself, such as `404`. See [How to trace requests](docs/product/how-to/trace-requests.md) and the [admin API reference](docs/product/reference/admin-api.md#request-trace).
- **The log backlog and stream carry a sequence number.** Every entry of `GET /_/api/admin/logs` has `seq`. The backlog filters the whole ring, not only its newest lines, and answers `truncated` and `last_seq`. The stream accepts `after=<seq>` and continues from the ring. A replay sends at most the newest 2000 matching lines; one `gap` event names the `seq` range that it did not send (the ring evicted it, or the bound left it out). The backlog answers `boot_id`, and the stream sends the event `hello` (`{"boot_id", "last_seq"}`) first; `seq` restarts at 1 when the process restarts, so a client drops its lines when `boot_id` changes. A message and each string field of an entry are cut at 2,048 bytes. See [How to view live logs](docs/product/how-to/view-live-logs.md).
- **The audit ring records failed sign-ins, replay rejections and public reads.** `login_failed`, `replay_rejected` and `public_read` reach the ring, and the proxy cleans them like every other entry. `GET /_/api/admin/audit?limit=` goes up to the size of both rings; it stopped at 500.
- **The audit ring has two rings.** Each ring holds `DGP_AUDIT_RING_SIZE` entries (default 500). The class of an entry follows the plane and the session, never the identity or a user name. An entry is a `record` when only a verified admin can cause the event, or when the proxy itself causes it: an admin API action made with a verified admin GUI session (a config apply, a change of users, groups or providers, a session action, job control by an admin, a password change, a backup or restore, a successful `recover-db`), a successful login that creates an admin GUI session (`login`, `login-as`, OAuth for an admin), and system events (`iam_reconcile_*`, `iam_sync_conflict`, mode changes, boot and config events). Every other entry is `traffic`: each event of the S3 data plane, whoever signed the request (`public_read`, `login_failed`, `replay_rejected`, `access_denied`, `s3_post`, `s3_post_denied` and every other S3 event), each admin API event without a verified admin GUI session (a failed login, a refused browser connect, the open-access connect, `external_login_refused`, a login that creates a non-admin browser session), the bulk object routes (`/_/api/admin/objects/*`) when the session is not an admin GUI session, and the start and end entries of every delete, copy or move job (`maintenance_delete_*`, `maintenance_copy_*`, `maintenance_move_*`), because any browser session can start one. A traffic entry keeps the real user name when the proxy knows it (the signer of a form upload, the user of an `access_denied`); only the ring changes. Traffic entries never push out a record, but anyone who can repeat a request can fill the traffic ring and push out older traffic entries. The stdout `AUDIT` lines keep the full trail. The answer merges both rings by time and gives each entry a `class`.
- **`DGP_AUDIT_RING_SIZE` has a ceiling.** A value above `100000` reads as `100000`, like `DGP_LOG_RING_SIZE`; `0` reads as the default.
- **An upload ends when it stalls, not when it is large (issue #204).** The 300-second limit of a request (`DGP_REQUEST_TIMEOUT_SECS`) no longer runs while the proxy reads a body above the spool threshold. Such a body is cut only when it sends less than the rate rule asks in one window: the same rule as for a response body, set by `DGP_RESPONSE_STALL_SECS` and `DGP_RESPONSE_MAX_HOLD_SECS`. A cut body answers `400 RequestTimeout`. The clock also waits while the proxy encodes, decodes or uploads the object, because those steps have their own stall limits. That includes the download of a reference from the backend and a server-side copy. A body that the backend sends follows the same rate rule: a backend that sends less than the rule asks in one window ends the read with a retryable `503`, for client requests and for replication, lifecycle, re-encrypt and heal alike. A form upload follows the same rate rule, with its size cap as the size. A body at or under the spool threshold keeps the 300-second limit, which now answers `504`.
- **A copy of a replication rule or a lifecycle transition ends when its stream stalls.** See `replication.object_timeout: auto` in the list of changed defaults.
- **One selector decides which objects a rule acts on.** Replication (the walk, the event consumer, the mirror delete and Verify), lifecycle (the age path and `retain-newest`) and the filter preview now ask one selector, which checks the bucket, the prefix, whether the key is a client object, and then the globs. One rule says which keys are client objects: a key that is no folder marker (`folder/`), no file of the proxy itself (`.dg/` at any depth, `reference.bin`, `*.delta`) and not below the config-sync folder `.deltaglider/` at any depth. Four differences come with it:
  - **The default of `exclude_globs` is now empty** for replication and lifecycle rules. It was `[".deltaglider/**"]`. A rule never selects a key below `.deltaglider/`, whatever its globs say, so the selected set of a rule does not change. A rule that already lists `.deltaglider/**` keeps the entry, and the entry now does nothing. A new rule in the admin UI starts with an empty exclude list.
  - **A lifecycle rule now acts on a client object named exactly `.deltaglider`** at the root of a bucket, as replication already did. Before, lifecycle skipped it.
  - **The filter preview counts folder markers as `internal`.** No rule acts on a folder marker, but `POST /_/api/admin/jobs/filter-preview` counted it as `included` (or `not_included`).
  - **Replication and the filter preview skip the files of the proxy itself**, as lifecycle already did. No client can create such a key, and no listing shows one, so nothing changes in practice.

- **One table declares every env-only setting.** The 80 or so `DGP_*` variables that only the environment sets (limits, timeouts, ring sizes, probes, shares) now have one row each in `src/config/tuning.rs`. A row holds the default, the bounds and the help text. `--show-env` and the "from env" badge of the admin UI read the same rows. The value of every variable, its default and its warning text stay the same, with three differences:
  - **A junk value warns once for each config load.** Before, a setting that an owner read at its use (for example `DGP_SESSION_TTL_HOURS=abc`) printed its warning at each read. Now the warning is printed when the config loads or applies.
  - **The log ring level applies from the first config load.** `DGP_LOG_RING_LEVEL` was read for each event. A log line that comes before the config loads is kept at `info`.
  - **The S3 client, health probe and spool settings come from the config that is loaded.** A change of the environment after the start never had an effect. This is now true for all of them, and a test cannot change one by `set_var`.
- **Dependencies are at their current major versions.** The proxy moves to `axum` 0.8, `s3s` 0.17, `reqwest` 0.13, `schemars` 1, `jsonwebtoken` 12, `rand` 0.10 and the current RustCrypto crates; the operator moves to `kube` 5 and `k8s-openapi` 0.29; the admin UI and the website use the latest versions of their packages. Four changes are visible:
  - **Outbound HTTPS trusts the certificate store of the system.** Webhook, Slack and OIDC requests used a list of root certificates that was built into the binary. They now use the certificate store of the operating system, so a host without one (the official image has `ca-certificates`) refuses every public HTTPS endpoint. A CA that you configure for an OIDC provider still works.
  - **A request with an `x-id` query parameter must name the operation that it sends.** The AWS SDKs add this parameter. The proxy now answers `InvalidRequest` when the parameter names another operation than the request is.
  - **A SigV4 request must be signed for the `s3` or the `sts` service.** A request that is signed for another service name gets `NotImplemented`.
  - **The self-signed TLS certificate and the JSON schema.** The certificate that the proxy generates when no certificate is configured still uses a P-256 key. The descriptions in the output of `config schema` keep their line breaks, and a field with one allowed value is written as `const`.
- **IAM conditions follow the AWS rules for a key that the request does not have (`iam-rs` 0.15).** The policy engine moves from `iam-rs` 0.0.23 to 0.15. These are the visible changes:
  - **A negated operator holds when the request has no value for its key.** AWS evaluates `StringNotLike`, `StringNotEquals`, `NotIpAddress` and the other negated operators as true when the key is not in the request. Before this release, the proxy evaluated them as false. For example, a Deny rule with `NotIpAddress` now applies to a request whose client address the proxy does not know. A negated operator with a `ForAnyValue:` or `ForAllValues:` qualifier is still false when the request has no value for the key.
  - **An Allow rule with a negated condition on a LIST key is refused.** Only a LIST request has `s3:prefix`, `s3:delimiter` and `s3:max-keys`, so a negated operator on one of these keys would be true for every read, write and delete, and an Allow rule with it would grant all of them. The proxy refuses such a rule when you save it (admin API, declarative reconcile and `config lint`). This covers every negated operator and its `IfExists` form, but not the forms with `ForAnyValue:` or `ForAllValues:`, which are false without the key. Write a positive condition instead (for example `StringLike` with the prefixes to allow), or put the negated condition in a Deny rule, where it stays valid. A stored Allow rule with such a condition grants nothing, and the proxy logs a warning that names the user or group, the rule and the key.
  - **A filtered listing checks a Deny on `list` against each name as a prefix.** The proxy checks each key and folder of a filtered LIST as if the user listed that name as the prefix. Without this, a Deny on `list` with `StringNotLike` on `s3:prefix` (the recipe in [Restrict access with conditions](docs/product/how-to/restrict-access-with-conditions.md)) would hide every name, because the check of a name has no `s3:prefix`. A Deny on `list` with a positive condition on `s3:prefix`, such as `StringLike` `"secret/*"`, now also hides the names that match it.
  - **A variable without a value matches nothing.** A resource with a policy variable that the request cannot fill matches no resource, and a condition value with such a variable equals no value. Before this release, the variable counted as empty text. The proxy fills `${iam:username}` and `${iam:access_key_id}` before it evaluates a policy, so this changes only policies that the proxy did not write.
  - **`Null` takes `"true"` and `"false"` as text, and a date operator takes an epoch number.** AWS accepts both forms. The proxy refused them when you saved the rule, and now it accepts them.
  - **The proxy refuses a positive `ForAllValues:` operator and a text operator on `s3:max-keys`.** AWS evaluates `ForAllValues:StringLike` and the other positive `ForAllValues:` operators as true when the request has no value for the key or when the value is empty, and the proxy sets no key with several values. So such a condition would let a root listing (`s3:prefix` is empty) through. The new engine also evaluates a negated text operator on the number `s3:max-keys` as true. The proxy refuses both conditions when you save the rule. A stored rule with one of them is contained: an Allow rule grants nothing, and a Deny rule applies without its condition.
- **The jobs database has a new schema (v2), and every job reports one set of status words.** The node-local file `deltaglider_jobs.db` now keeps all job state in three tables: one row for each replication and lifecycle rule, one row for each run (rule runs and one-off jobs alike), and the failures of each run. Seven breaks come with it:
  - **The first start of this release converts the file once and keeps only the rules.** The pause flag of each rule, the time when it is next due, and its lifetime counters are copied. The run history, the failure lists and the resume cursors are dropped, so the next run of each rule starts its walk from the beginning. The conversion runs in one transaction, so a crash in the middle leaves the old file as it was.
  - **The proxy refuses to start while a one-off job is still active in the old file.** A queued, running or cancelling re-encrypt, migrate, backfill or delete job would lose its state in the conversion. The error names the job and the file is not changed. Let the job finish (or cancel it) on the previous release, then upgrade.
  - **The status words are now `queued`, `running`, `paused`, `cancelling`, `cancelled`, `deferred`, `completed` and `failed`.** The admin API, the audit log and the admin UI use only these words. A run that ended without errors, which said `succeeded`, now says `completed`. A run that ended with failed objects, which said `completed_with_errors`, now says `completed`, and its failure count tells the difference. A replication run that a page budget stopped, which said `stopped`, now says `deferred`. A rule that never ran still shows `idle` in `GET /_/api/admin/jobs`.
  - **The field `status_raw` is gone** from the rows of `GET /_/api/admin/jobs` and from the runs of `GET /_/api/admin/jobs/:id/runs`. The field `status` carries the one vocabulary.
  - **The `cursor` of `GET /_/api/admin/jobs/runs` has a new format.** A cursor from an older release is refused. Start again from the first page.
  - **The audit actions name the new status words.** For example, an action that ended in `_completed_with_errors` now ends in `_completed`.
  - **A re-encrypt job in the conversion row of a bucket carries `failed`.** The UI uses it to show that a `completed` job did not end clean.
- **Every refused write names its reason.** The S3 API, the form `POST` and the bulk copy, move and delete of the admin API now ask one admission check, in one fixed order: a maintenance job on the bucket, the reserved coordination bucket, the health of the backend, the encryption checks, the `replication_target_only` marker, and the disk. Each refusal of that check now has the header `x-deltaglider-reason`, and an admin refusal also has the same value in the `reason` field of its JSON body. The values are `maintenance`, `reserved-bucket`, `backend-unavailable`, `encryption-unverified`, `read-only`, `replication-target-only` and `uploads-paused`. Before, only `uploads-paused` had the header. The status codes and the messages stay the same, with the exceptions that follow. Replication, lifecycle and the bucket jobs also pass the admission that they got to each write, and the proxy has no way to store or delete an object without one. Their refusals do not change.
- **A form `POST` checks a maintenance job and the backend health first.** The browser upload with `multipart/form-data` used to check the `replication_target_only` marker and the disk before the maintenance job and the backend health. It now uses the order of the other S3 requests. So, a form `POST` to a bucket that has a maintenance job and is also a replication target now gets `503 SlowDown` (it got `403 AccessDenied`). When the backend of that bucket is also unhealthy, the request gets `503 ServiceUnavailable` (it got `403 AccessDenied`). A form `POST` to a bucket that has a maintenance job and is on a full disk now gets `503 SlowDown` with the maintenance message (it got the message "Uploads are paused because the server's disk is full").
- **A bulk copy or move of the admin API checks the backend health.** Before, a copy or a move into a bucket whose backend the health check closed started anyway, and each object failed on its own. The request now gets `503` with the code `unavailable` and `reason: "backend-unavailable"` before it starts. A move checks the backend of its source bucket too. When the destination is also a replication target, the health refusal comes first (it was `403`).
- **Lifecycle rules and bucket jobs take the shared lease, so they no longer run twice on two instances.** With a coordination bucket (`config_sync_bucket`), a lifecycle rule takes the lease object `_dgp/leases/lifecycle/<rule>.json`, as replication rules already did, and a re-encrypt, migrate or metadata-backfill job takes `_dgp/leases/bucket/<bucket>.json` for its bucket. A bucket job whose bucket another instance holds waits and tries again later. Delete, copy and move jobs keep node-local leases. Five more changes come with it:
  - **Lifecycle rules need the jobs database.** When the proxy cannot open `deltaglider_jobs.db`, no lifecycle rule runs (before, the scheduler ran rules with an in-memory lock only).
  - **A lifecycle pause or kill goes through the jobs database.** The run reads it within a quarter of a second and stops at the next object. A kill reaches only a run on the instance that receives the request.
  - **A lifecycle rule delete takes the rule lease**, and it is refused while a run of the rule is active.
  - **The field `detail.live` is gone** from the lifecycle rows of `GET /_/api/admin/jobs`. The running counters are in `progress`, and the run row of `GET /_/api/admin/jobs/lifecycle:<name>/runs` carries them too.
  - **Every job renews its lease only in the background, at the heartbeat interval.** A job that cannot renew its lease stops at the next object. Before, lifecycle and maintenance jobs also renewed the lease once per listing page.
- **Lifecycle runs, delete jobs and the version purge page through the walk of the other jobs.** Four changes are visible:
  - **A lifecycle run whose saved cursor the storage refuses starts again at the top of its prefix in the same run.** Before, the run ended `failed` and dropped the cursor, so only the next run started at the top.
  - **A delete job and the purge of old plaintext versions retry a listing that failed for a short-lived reason in place.** A timeout, a `5xx` answer or a throttle is retried five times with the same cursor before the job goes back to the queue. Any other listing error fails the job at once. Before, every error sent the job back to the queue.
  - **A delete job waits when the health check closes its backend during a page.** The job defers before its cursor passes the page, so the keys that failed are deleted again when the backend is back. Before, they counted as failed and the job went on.
  - **A graceful shutdown stops a lifecycle run at the next object.** The run is not settled, so the next start reports it as interrupted, as it did when the process ended in the middle of the run.
- **The admin bulk copy and move run as jobs, and every one-off job starts at one request.** `POST /_/api/admin/jobs` with `{"kind": "...", "params": {...}}` starts a delete, copy, move, re-encrypt, backfill or migrate job and answers `202` with the job id. A copy or move job runs on the server, so closing the browser tab no longer stops it. The changes that a script or a user sees:
  - **A copy or move answers `202` before it copies anything.** The counts and the failures come from `GET /_/api/admin/objects/jobs/:id`, and `POST /_/api/admin/objects/jobs/:id/cancel` stops the job after its current page. The failures are kept with the job (the first 100 are shown), not in the answer of the request.
  - **A move deletes sources page by page.** The job works in pages of 500 items. It deletes the sources of a page only after every copy of that page landed, so one failed copy keeps the sources of its own page. Before, one failed copy kept every source of the request (the browser sent requests of 500 items, so the effect is the same).
  - **A write gate that a maintenance job arms during a copy or move makes the job wait.** The job runs the page again when the gate opens. A refusal that does not end by itself (the coordination bucket, a read-only bucket, a bucket that accepts only replication writes) fails the job. Before, each object of the request failed on its own.
  - **The fields `skipped_items` and the per-item reason slug are gone.** The job counts the items that `no_overwrite` kept as `objects_skipped`.
  - **A copy that a resumed job finds already done counts as copied.** When the job runs a page again after a restart, a destination that holds the same object as the source is not copied again and is not reported as skipped.
  - **A user without admin rights gets `404`, not `403`, for a job that another user started.** The bucket status of `GET /_/api/admin/jobs/bucket/:bucket` lists running delete, copy and move jobs under `bulk` (it was `deletes`), and it lists only the jobs that the session may stop.
  - **A job stops when its user is disabled or loses the admin role.** The job checks its user against the live IAM index before each page. An admin job of a user who is no longer an admin fails. A browser job of a user who is disabled fails; one whose permissions shrink records an `AccessDenied` failure for each item that the user may no longer touch.
  - **The audit actions are `bulk_copy_job_started` and `bulk_move_job_started`.** They replace `bulk_copy` and `bulk_move`, which the proxy wrote after the request ended.
  - **The admin kinds need an admin session.** A re-encrypt, backfill or migrate job starts only from an admin session, and the migrate job takes its bucket in `params` (`"bucket": "db-archive"`).
  - **The file browser no longer warns when you leave the page during a copy or move.** The job runs on without the tab. When you cancel, the progress line says "Stopping after this page".
- **The Verify of a replication rule lists each side through the walk of the other jobs.** When the storage refuses the cursor of a page, the listing starts again from the top of the prefix once, as in the other jobs; before, the Verify failed. A listing that fails for a short-lived reason is still retried five times, with the pauses of the other jobs.
- **The Verify of a replication rule is a job.** `POST /_/api/admin/jobs` with `{"kind": "verify", "params": {"rule": "releases-to-dr", "scope": "all"}}` starts it (`"scope": "unresolved"` re-checks only the objects that the last audit could not read) and answers `202` with `{job_id, id}`. The run shows on the Jobs page and in `GET /_/api/admin/jobs/runs?kind=verify`, and `POST /_/api/admin/jobs/maintenance:<n>/cancel` stops it. `GET /_/api/admin/jobs/replication:<rule>/verify` still answers the newest verify of the rule and its kept result. The changes that a script or a user sees:
  - **Only an admin session starts a verify.** A browser session of a user without admin rights gets `403` with `admin_session_required`.
  - **The status words are those of every job run.** `done` is now `completed`, and an active verify is `queued`, `running` or `cancelling`. The view also has `job_id` and `scope`.
  - **A second start while a verify of the rule is active gets `409`.** Before, the request joined the running audit and answered `202` with its status.
  - **A restart resumes a running verify.** The job runs again from its start. Before, the next start marked the audit `failed` with "proxy restarted mid-audit".
  - **With a coordination bucket, a verify takes the lease `_dgp/leases/verify/<rule>.json`**, so two instances no longer audit one rule at the same time. Its lease uses the timing of the maintenance jobs (`advanced.jobs`, 60 seconds by default); the 30-minute default of the parity audit is gone.
  - **A verify waits while the backend of the source bucket is unavailable**, as the other maintenance jobs do.
  - **The run records what the audit found.** Its counters are the compared source objects, the matches and the objects that the audit could not read; its note is the verdict; and each unread object is a failure of the run.
  - **A verify needs the jobs database.** Without `deltaglider_jobs.db`, the start answers `503`. Before, the request ran the audit inside the request.
  - **The kept result of a verify moves to a new table.** The jobs database keeps it in `verify_results`, one row per rule. The table `replication_parity` of the jobs database is dropped at the conversion to schema v2, so the result of an older audit is gone after the upgrade. Run the Verify again.
- **A bucket scan is a job.** `POST /_/api/admin/jobs` with `{"kind": "scan", "params": {"bucket": "releases"}}` starts the scan that counts the objects, the original bytes and the stored bytes of the bucket, and answers `202` with `{job_id, id}`. With `"prefix": "v2/"` it counts one folder. The **Rescan** button of the dashboard and **Compute size** in the file browser start the same job. The run shows on the Jobs page and in `GET /_/api/admin/jobs/runs?kind=scan`, and `POST /_/api/admin/jobs/maintenance:<n>/cancel` stops it. `GET /_/api/admin/usage/<bucket>` answers the result, the active scan and the newest run. The changes that a script or a user sees:
  - **The dashboard follows a scan by reading its usage once a second.** The progress stream (server-sent events) is gone.
  - **A start while a scan of the bucket or folder is active names that scan.** It answers `202` with the id of the active run, as the old start joined the running scan.
  - **The kept results move to the jobs database.** The proxy keeps each result in the table `census_prefix` of `deltaglider_jobs.db` and no longer reads the directory `.deltaglider_scans/`. The results of older scans are gone after the upgrade: scan the buckets again, and remove the directory by hand.
  - **A restart resumes a running scan.** The job runs again from its start. Before, a restart lost the scan.
  - **With a coordination bucket, a scan takes the lease `_dgp/leases/scan/totals:<bucket>.json`**, so two instances no longer scan one bucket at the same time.
  - **A scan waits while the backend of the bucket is unavailable**, as the other maintenance jobs do, and it waits for a free place in the worker (at most 4 jobs of the parallel lane run at the same time).
  - **The run records the counts.** Its counters are the objects (`processed`), the original bytes (`bytes`), the stored bytes (`stored_bytes`) and the listing pages (`pages`); its note is the object count and the savings, or says that the result is an estimate.
  - **A scan needs the jobs database.** Without `deltaglider_jobs.db`, the start answers `503`, and the usage requests answer `disabled`.
- **A compression-health scan is a job.** It is a `scan` job with `"what": "delta_efficiency"`: `POST /_/api/admin/jobs` with `{"kind": "scan", "params": {"bucket": "releases", "what": "delta_efficiency"}}`. The **Compression health** page starts it when the bucket has no report that is younger than 1 hour, and **Re-scan** starts a new one. The run shows on the Jobs page, and a cancel stops it. The changes that a script or a user sees:
  - **`GET /_/api/admin/diagnostics/delta-efficiency` never starts a scan.** It answers the active scan (`202`, `status: "scan_running"`, with `listed_keys` and the new `job_id`), the kept report younger than 1 hour (`200`), the failure of the newest scan (`202`, `status: "scan_failed"`, with the note of the run as `error`), or `202` with the new `status: "idle"`. The statuses `scan_started` and `scan_already_running` are gone. A script that read the report with one GET must start the scan first.
  - **An active scan comes before the kept report.** Before, a GET during a re-scan answered the old report until the new one landed.
  - **A failed scan stays failed until a new scan starts.** Before, the proxy forgot the failure after about a minute, and the next GET started a new scan.
  - **The report survives a restart.** The proxy keeps it in the table `scan_results` of `deltaglider_jobs.db`, so the page needs the jobs database (`503` without it). A restart resumes a running scan from its start.
  - **With a coordination bucket, the scan takes the lease `_dgp/leases/scan/delta_efficiency:<bucket>.json`**, waits while the backend of the bucket is unavailable, and waits for a free place in the parallel lane of the worker.
  - **The run records the listed keys** (`processed`), and its note counts the folders with deltas and the folders that need a new reference.
- **The usage counters live in the jobs database.** The per-bucket counters (objects, original bytes, stored bytes, and the time of the last scan that the quota trusts) are now the table `census` of `deltaglider_jobs.db`. The file `deltaglider_usage.db` is gone: the first start of this release moves its rows into the jobs database, the trust mark of each bucket with them, and deletes the file. A file that does not read is deleted with a warning, and the next scan of each bucket repairs its counter.
  - **No jobs database, no usage counters.** When no key opens the config database, the proxy does not open the jobs database, so it keeps no usage counters: `/_/stats` reports zeros, the usage requests answer `disabled`, and the proxy does not enforce bucket quotas. Before, the counters were in a plain file that always opened.
- **One census answers every usage, savings and quota question.** The scan results of buckets and folders are now snapshots in the jobs database, beside the usage counters. The dashboard, the file browser, `/_/stats` and the quota check read the census, and no reader keeps a cache of its own. The changes that a script or a user sees:
  - **Two usage requests replace six.** `GET /_/api/admin/usage` answers every bucket (its counter, its newest scan and its active scan), and `GET /_/api/admin/usage/<bucket>?prefix=<folder>` answers one bucket or folder, with the folders directly below it. Neither request starts a scan.
  - **A folder size comes from a scan job.** **Compute size** in the file browser starts a `scan` job with the folder as `prefix`, and the size stays until the next scan of the folder or of a folder above it. A scan keeps the sizes of up to 4,096 folders below the scanned one, so a folder that a scan of its parent counted shows its size with no scan of its own. Before, the browser asked for a size scan that the proxy kept in memory for 5 minutes. The savings figure of a folder no longer computes itself: it shows the figures of the newest scan, with its age.
  - **A scan counts every object.** The size scan stopped after 100,000 keys and answered `truncated: true`. A scan job lists the whole bucket or folder, and it sends a `HEAD` request for each object whose original size the listing does not tell, so its result is exact unless a `HEAD` fails (`estimated: true`).
  - **The quota check starts a scan job.** A bucket whose counter no scan reconciled starts a `scan` job with the origin `quota` when no scan of the bucket is younger than `DGP_USAGE_CACHE_TTL_SECS`, at most one per bucket per minute. The job shows on the Jobs page. A Rescan that starts while such a job runs follows that job, so it writes the counter only when no write changed the bucket during the listing.
  - **`/_/stats` reads the counters on every request.** The 10-second cache of the all-buckets answer is gone.
  - **The savings figure of a bulk copy, move or delete is not cleared.** The figures of a folder are those of its newest scan, so a change shows after the next scan.
  - **One "Storage and savings" list on the dashboard.** The **Storage used** card of the Monitoring view is gone. The Analytics view lists each bucket once, with its sizes, the age of its newest scan and one **Rescan** button; **Rescan all** scans every bucket. The bucket-size text of the file browser has the same **Rescan** button (⟳).
- **The operator is built for the Kubernetes 1.33 API.** `k8s-openapi` 0.29 has no 1.32 API set. The operator uses only stable APIs, so it still runs on older clusters.
- **A maintenance job that arms a bucket stops the background copies into it at once.** A replication, lifecycle or event copy that still reads its source or encodes its delta stops with its own result, which is no failure of the object (no failure record, no strike on the object, no failed run): the walk keeps the object unsettled and defers the run, the event consumer holds the event, and a lifecycle run defers. The job no longer waits for the copy to finish or to reach its object timeout. A copy that already sends its final write keeps running and ends whole under its write count, so the job waits for that write only. The held event or the next run copies the object again.
- **A `CompleteMultipartUpload` that a client cuts after its first backend write ends whole.** Before that write, a dropped request still stops the store (the join of the parts, the delta encode) and leaves the upload open. From the first write on, the store runs in its own task that holds the write count and the key lock until the write and its bookkeeping (the upload, the usage count, the event) end. Before, a cut during the write of an S3 backend released the lock and the count while the write could still land and replace a newer object. A retry now joins the running store or gets the tombstone, with no second write.
- **A write whose client has left keeps its share of the request slots until it ends.** The slots (the global cap and the share of the backend) went back when the client left, while the commit task still wrote to the backend, so a burst of cut requests could run more writes than the caps allow. The commit task of a PutObject, CopyObject, delete and CompleteMultipartUpload now holds a share of the slots to its end.
- **A shutdown waits for the writes whose client has left.** After the listener stops, the proxy waits up to 15 seconds for every commit task to end and, at the same time, for a running maintenance job, before it flushes the usage counters and the event queue. A second `SIGTERM` or Ctrl-C ends that wait at once. Before, the process could end in the middle of a backend write. The longest stop is now 45 seconds (10 for the requests, 15 for these two, 10 for the event queue, 10 for blocking work), still below the `terminationGracePeriodSeconds` of 60 that the Helm chart and the operator set; before, it was 40 seconds.
- **A client write that repairs a reference with stripped metadata begins its commit before the repair.** A client that left during the repair no longer stops the store in the middle of the write of the reference. The repair job of the metadata backfill is the only writer that begins no commit.
- **The confirmation of an object that an earlier try of a CompleteMultipartUpload left ends whole.** Once the retry has found its own object, the bookkeeping (the upload, the usage count, the event) runs in its own task, so a client that leaves at that moment cannot leave the upload open.

### Removed

- **The admission predicate `config_flag`.** No flag was ever defined, so a block that used it never matched. A config with `config_flag` in an admission block now fails to load, with an error that says the predicate was removed. Delete the predicate from the block.
- **The admission predicate `source_ip`.** Use `source_ip_list` with one entry, for example `source_ip_list: ["203.0.113.9"]`. A config with `source_ip` now fails to load, and the error names `source_ip_list`. The block editor of the admin UI has one field, "Source IPs", which writes `source_ip_list`.
- **The lifecycle action name `archive`.** It was another name for `transition`. A rule with `type: archive` now fails to load, and the error names `transition`. Change the type to `transition`; the other fields stay the same.
- **The command-line flag `--set-admin-password`.** It was another name for `--set-bootstrap-password`. Use `--set-bootstrap-password`.
- **The request `POST /_/api/admin/objects/delete`.** The file browser did not use it. A script that calls it must start a delete job with `POST /_/api/admin/jobs` and the kind `delete` instead. A delete job runs on the server, accepts folders of any size, and does not stop when the client closes the connection. The streamed `application/x-ndjson` answer of the removed request is gone with it.
- **The requests that started a job or copied objects one at a time.** `POST /_/api/admin/objects/copy`, `POST /_/api/admin/objects/move`, `POST /_/api/admin/objects/delete-jobs`, `POST /_/api/admin/objects/delete-jobs/:id/cancel`, `POST /_/api/admin/jobs/reencrypt`, `POST /_/api/admin/jobs/backfill-metadata` and `POST /_/api/admin/buckets/:bucket/migrate` are gone. Send `POST /_/api/admin/jobs` with the kind (`copy`, `move`, `delete`, `reencrypt`, `backfill-metadata` or `migrate`) and the old body as `params`; a migrate puts the bucket in `params`. Stop a delete, copy or move job with `POST /_/api/admin/objects/jobs/:id/cancel`.
- **The requests that started and stopped a Verify.** `POST /_/api/admin/jobs/replication:<rule>/verify` (also with `?scope=unresolved`), `POST /_/api/admin/jobs/replication:<rule>/verify/cancel` and the action `verify` of a replication rule are gone. Start a verify with `POST /_/api/admin/jobs` and the kind `verify`, and stop it with `POST /_/api/admin/jobs/maintenance:<n>/cancel`.
- **The requests that started, followed and removed a bucket scan.** `POST /_/api/admin/diagnostics/scan/start`, `POST /_/api/admin/diagnostics/scan/stop`, `GET /_/api/admin/diagnostics/scan/stream` and `DELETE /_/api/admin/diagnostics/scan` are gone. Start a scan with `POST /_/api/admin/jobs` and the kind `scan`, follow it with `GET /_/api/admin/usage/<bucket>`, and stop it with `POST /_/api/admin/jobs/maintenance:<n>/cancel`. A kept result stays until the next scan of the bucket replaces it.
- **The request `POST /_/api/admin/diagnostics/delta-efficiency/scan`.** Start a compression-health scan with `POST /_/api/admin/jobs`, the kind `scan` and `"what": "delta_efficiency"`.
- **The usage, savings and scan-status requests.** `POST /_/api/admin/usage/scan`, `GET /_/api/admin/usage/bucket/:bucket`, `GET /_/api/admin/usage/buckets`, `POST /_/api/admin/usage/refresh`, `GET /_/api/admin/deltaspace/savings` and `GET /_/api/admin/diagnostics/scan/status` are gone. Read usage with `GET /_/api/admin/usage` or `GET /_/api/admin/usage/<bucket>?prefix=<folder>`, and start a scan with `POST /_/api/admin/jobs` and the kind `scan`. The old `GET /_/api/admin/usage?prefix=` tree is gone with them.
- **The setting `DGP_REFERENCE_SCAN_LIMIT`.** It capped the baselines that the savings figure of a folder counted. A scan job counts every baseline, so the setting has no use. The proxy ignores the variable.
- **Six counter requests, and two counters.** The requests `GET /_/api/admin/iam/version`, `/ext-auth/version`, `/jobs/parity-version` and `/jobs/replication-event-version` are replaced by one request, `GET /_/api/admin/versions`. It answers one JSON object with the counters `iam`, `ext_auth`, `parity` and `replication_event`. The counters behind `/usage-scan-version` and `/jobs/replication-run-version` are gone: a script that waits for a scan reads the run of its job (`GET /_/api/admin/usage/<bucket>` names it in `last_run`). A script that waits on one of the old requests must read the named counter of `/versions`.
- **The sweep of the relay directory of releases before 2.3.** A directory `deltaglider-mpu-relay` in the system temporary directory, left by a proxy of such a release, now stays on disk until you remove it by hand.
- **The `deltaglider_proxy s3` commands: `cp`, `sync`, `rm`, `ls`, `stats`, `verify`, `migrate`, `purge`, `get-bucket-acl` and `put-bucket-acl`.** Each command ran its own copy of the delta engine and wrote the delta-storage layout outside the object write lock of the proxy. Use any S3 client against the proxy instead, for example `aws s3 cp --endpoint-url https://s3.acme.example`. To move a bucket between backends, use the migrate job in the admin GUI. `deltaglider_proxy s3 ...` now exits with code `2` and a message that names the replacement. The exit codes `8`, `9` and `10` belonged to these commands and are gone. The `config` and `admission trace` commands are unchanged.

### Added

- **Every page of the new interface (`?ui=next`, #223).** Every page of the Settings sidebar, the Setup Wizard, the sign-in screens, the screens for a missing page or a missing permission, the session-expired dialog and the documentation viewer open in the new interface. No link of the new interface opens the classic interface, except "Classic Interface" in the main menu. The flag `ui=next` stays on every way out and back: the sign-in, the OAuth return, the docs links and the Help menu. A classic admin or docs address with `?ui=next` moves to its canonical address and keeps the flag and the other query parameters. A first start with no backend opens the Setup Wizard in the new interface.
  - **System and Compression Health.** System holds Storage, the space limits with the source of each value (#196), the listener and TLS, the caches, the request limits, the log level, the config sync bucket, the encryption witness, the YAML export and import, and the backup. The largest file is one field: empty means Automatic, a number is GiB (#204). Every Settings page shows a banner for a full disk and for a config file that the proxy cannot write.
  - **Verify, Heal Metadata, Re-Encrypt and encryption.** The page of a replication rule has a **Verify Copies…** action that shows the audit of its copies with its progress, its result and a re-check of the objects that the audit could not read. The Jobs page starts **Heal Metadata…** and **Re-Encrypt Buckets…** for several buckets at once. The Backends page and the Buckets page change the encryption of a backend or of a bucket, rotate its key, review the objects that the change converts, resume a stopped conversion, check a backend for atomic writes again, and check and clear a legacy key.
  - **Objects and Delivery.** The Objects screen shows the hints of the classic browser ("Only System Files", "Nothing Is Stored Here", a bucket that is not on its backend, the note about compressed files that the proxy stores whole, the tip for a session that reaches files only), and an administrator sees "Add Demo Data" in an empty bucket. The Delivery dialog holds the Slack setup steps and a sample message. The Users, Groups and External Authentication pages say where the data lives and link to the backup on the System page. Both interfaces read these texts from one module each, so they cannot differ.
  - **One rule for every change.** Each dialog that checks a change before it applies it, also the Settings YAML import and the IAM import, sends the copy that the check showed, and applies it once. Each destructive dialog names its target.
- **Opt-in opaque ETags for proxy-encrypted S3 buckets (#130).** An `aes256-gcm-proxy` block on an S3 backend or bucket now takes `opaque_etag: true`. Every write, read, conditional request and listing then uses the backend's stored ETag instead of the plaintext MD5, and no response shows a plaintext hash: not the MD5, the SHA-256 of the content or the SHA-256 of the reference, in headers, metadata or listings. Passthrough uploads write no `!!2` listing token and cold listings of passthrough objects read no tokens. The flag is refused on filesystem backends and in other encryption modes, is tracked by the encryption witness, appears in `GET /_/api/admin/buckets` (`effective_encryption.opaque_etag`) and `GET /_/api/admin/backends`, and has an **Opaque ETags (not the MD5)** switch in the admin UI. See [Opaque ETags](docs/product/reference/encryption.md#opaque-etags). An older release refuses a config file with this field.
- **Read an encrypted bucket that was restored under another name (#131).** A bucket block in `aes256-gcm-proxy` mode takes `previous_locations`: up to 4 old bucket names whose seals the bucket also opens. Reads, HEAD, range requests and listings then work, and the re-encrypt job seals each such object for the new name and counts it in `objects_relocated` (`GET /jobs/:id/runs`). The proxy never writes at an old name, and it refuses a name that a bucket of the config uses. `GET /_/api/admin/buckets` shows the list in `effective_encryption.previous_locations`, the metric `deltaglider_encryption_previous_location_reads_total{bucket}` counts the reads, and the bucket card has a **Previous bucket names** editor. See [How to restore an encrypted bucket under another name](docs/product/how-to/restore-an-encrypted-bucket-under-another-name.md). An older release refuses a config file with this field.
- **Signed entries of the encryption witness (#129).** Someone who can write the sync bucket can no longer change what the instances agree on: an entry that was edited, moved, copied from another cluster, rolled back or deleted is a refusal of writes to that storage, with the reason in the status. `previous_key_entries` tells when `DGP_CONFIG_DB_KEY_PREVIOUS` can go. [The entries are signed](docs/product/how-to/run-multiple-instances.md#the-entries-are-signed).
- **Conditional writes for users, groups, providers and mapping rules.** Every answer that contains such a row also contains its `version`. A `PUT`, a `DELETE` or a `rotate-keys` that sends this version in `If-Match` is refused with `409` (`error: "stale_version"`) when the row changed in the meantime, and nothing is written. Before this, two admins who edited one user, group, provider or rule overwrote each other without a message. The admin UI sends the version of the row that it shows. The switches and the member changes send no version, because each of them changes one thing only. A request without `If-Match` is not checked (#222).
- **Two buttons on the Storage card clean up the spool (issue #204).** While uploads are paused or a disk is filling up, **Remove N unfinished uploads** deletes the multipart uploads that no client touched for one hour and that have no part in flight, and **Clear cached files** deletes the cached reconstructions and reference files that no request reads. Each button shows its size and says what it freed. The requests are `POST /_/api/admin/storage/cleanup/uploads` and `/cache`; they take no list of ids, work only in an admin GUI session and write an audit entry. The `GET /_/api/admin/storage/status` answer of an admin session has a `cleanup` object with the two counts.
- **`limits.mpu_reconstruct_max` and `limits.max_passthrough`.** `GET /_/api/admin/config` shows the effective value and the source (`auto`, `explicit` or `env`) of the two limits.
- **Send a test event to a destination.** `POST /_/api/admin/event-delivery/test` with `{"destination": "<name>"}` posts one event of the kind `DeliveryTest` to a saved destination and answers whether the receiver took it. It also works while the destination or event delivery is off, and it writes nothing to the event log. Both interfaces have a button for it.
- **Turn one destination off.** An entry of `advanced.event_delivery.destinations` takes `enabled: false`. The proxy then sends no event to it and keeps none for it, and its settings and secrets stay. An older release refuses a config file that holds this field.
- **Pause and kill a rule on every instance.** With a coordination bucket, a pause, a resume and a kill of a replication or lifecycle rule now reach the instance that runs it, within about 10 seconds. The job row lists the runs of the other instances in `peer_runs`. Before, a pause stopped the rule only on the instance that got the request.
- **Page through the runs of a rule.** `GET /_/api/admin/jobs/:id/runs` takes `before` and answers `next_before`, and `GET /_/api/admin/jobs/<rule>%23<run>` answers one run.
- **A switch between the classic and the new interface in the theme menus.** The account menu and the ⌘K palette of the classic interface list "New interface (Adwaita)" beside the theme styles. It remembers the choice and opens the same page in the new interface; a page with no new version opens its nearest page, else Objects. Every user sees it, not only admins. The main menu of the new interface shows the interface as a selected pair, "New Interface (Adwaita)" and "Classic Interface", and "Classic Interface" replaces "Use Classic Interface".
- **Search Bucket… in the new file browser (`?ui=next`).** The folder menu and Go To… open a search of every key under the current folder, subfolders included, whose name holds a text (case ignored). The scan starts on Enter, shows how many keys it scanned and how many matched, and can be stopped and continued. The view is in the URL, so a reload shows the same search again without starting the scan. The new request `GET /_/api/admin/objects/search` scans a bounded part of the bucket per request and returns a sealed cursor for the rest; it shows exactly the keys that an S3 `LIST` by the same user shows. See [Admin API](docs/product/reference/admin-api.md#object-operations-browse-panel).
- **Delete with Undo in the new interface (`?ui=next`, #216).** A delete of one object, or of a selection of objects on one folder page, no longer asks for a confirmation. The proxy starts a delete job that waits 10 seconds, the rows leave the list at once, and a toast offers Undo for those 10 seconds (also with Ctrl+Z or Cmd+Z). When another toast replaces it, the Undo comes back after that toast closes, while the server still holds the waiting job. Undo cancels the job before it deletes anything. Each key carries the ETag and the LastModified time that the browser saw, so an object that a client writes again during the wait, even with the same bytes, is kept and reported as changed. A folder or a larger selection keeps the confirmation dialog. The job lives in the jobs database of the proxy, so closing the tab does not stop it and a restart keeps it. Undo works only on the node that holds the job. Only the browser session that started a delete gets its notice and its Undo: an admin who may cancel every job sees the deletes of other users, but cannot undo them with Ctrl+Z. Each press sends a random request id, so a Retry after a start that got no answer never makes a second job. A repeated start gets its first job back (`200` with `repeat: true`) even when a write gate now refuses new deletes, and a request id that names another selection gets `409`. After a cancel that got `409` or no answer, the browser reads the job and reports what really happened. The version check takes the backend type from the backend that holds the bucket, not from the default backend. The admin API gains `delay_secs`, `etags`, `modified` and `request_id` on the `delete` job kind, and `own` and `request_id` on the jobs of the bucket status (see [Delayed delete](docs/product/reference/admin-api.md#delayed-delete-undo)). S3 `DeleteObject` and `DeleteObjects` requests still delete at once.
- **A best-vs-worst figure on the file formats page.** The top of [File formats and delta compression](docs/product/reference/file-formats.md) shows what four versions cost to store (one full copy plus the changes for a `.tar`, four full copies for a `.tar.xz`) and the typical formats on each side. A test checks every extension in the figure against its row in the table. The home page shows the same figure under the workload table.

### Fixed

- A confirm dialog of a row sends the stored version after a refusal, and its words follow the stored row (UX hunt r51). Before, when another admin changed the row after you opened the dialog, the first press was refused, and every later press sent the same old version and was refused again; only Cancel and a new open helped. This was true for Turn On, Turn Off and Delete Destination of Event Delivery, Delete Rule of Replication and Lifecycle, Delete User and Delete Group, Delete Provider, Disable Provider and Delete Rule of External Authentication, and Duplicate User and Duplicate Group in both interfaces. Now the dialog stays open, takes the stored row and its version, and names the fields that changed, for example "Another admin changed the destination d2 (URL (a secret)) after this dialog opened, so nothing was saved". The next press sends the stored version. Nothing is sent again by itself. The text of the dialog follows the stored row: when the other admin changed the objects of a destination, Turn On names their objects. A refusal of a row that another admin deleted closes the dialog and says so in a message that stays until you close it.
- Turn On of an event destination asks for a tick when another admin changed its receiver, its events or its objects after you opened the dialog (UX hunt r51, S50-1). Before, Turn On had no merge: it was refused, and no tick appeared. Now the dialog names each change, for example "Turn On with their URL (a secret)", and Turn On waits until each line is ticked. A secret that the proxy cannot fingerprint counts as changed. Turn Off and Delete need no tick, because they send nothing to a receiver.
- **A filesystem backend whose data directory is gone answers `503` at once, never "no such key", "no such bucket" or an empty list.** Before, a GET of an existing object answered `404 NoSuchKey` and a LIST answered `200` with no objects for up to 5 seconds, because a cached bucket check answered for the backend. A sync tool can read such an answer as a delete. The bucket check now asks the backend whether it can answer on every request, and requests work again as soon as the directory returns.
- **Every listing and walk of a filesystem backend checks that its data directory is there before it answers empty.** The usage scan, the bucket size, the reference walks and the HEAD of a key that the maintenance jobs and event replication send now fail while the directory is gone, so no job records an empty result for a backend that is down.
- **A request that finds a backend unreachable marks it unavailable at once.** Before, the health state and both interfaces changed only at the next health round (30 seconds by default). The backend is now probed again every 2 seconds until it answers, so its buckets open again within seconds.
- **The configuration gate for encryption keys reads a live bucket listing.** It no longer uses the bucket list that is kept for 5 seconds, so a bucket that was restored or moved in a moment ago counts as present.
- **Both interfaces say that a backend does not answer, and never call its bucket missing.** A bucket that the bucket list does not show is now asked for by name. A `404` or `403` still reads "No bucket named …", but a `503` or no answer reads "Backend does not answer" with **Try Again**.
- **One rule decides when a dialog, a form or the setup wizard asks "Discard your input?", in both interfaces.** A changed radio button, checkbox, switch or select now counts like a text field, and a dialog that you only opened, or only moved the focus in, never asks. Cancel asks too, not only Esc. The classic **New backend** form, the **Change admin password** card and the setup wizard keep their input when you use the sidebar or reload the page.
- **A session that ends while a form is open asks before it drops the form.** The question comes before the sign-in screen, and **Keep Editing** keeps the form, also when the form's own request waits for a new sign-in.
- **A session that ends over unsaved input signs in again over the page.** When the proxy finds the session over, an open form first gets the sign-in dialog, and the form stays as it was. **Cancel** falls back to the discard question.
- **The new Dashboard says what its history holds, and says it when the rate is zero.** The note shows how much data exists (for example "12 s of data so far") next to the 5 minutes that the charts keep, and says when automatic refresh is off. A request rate of zero reads "None now" and keeps the total since the start; a very small rate reads "<0.1/s".
- **The Retry button of a failed Dashboard load stays in place.** The page no longer scrapes again each second while the first scrape fails.
- **A session without S3 keys no longer logs a console error on each page load.**
- **Menus, lists and dialogs of the classic interface open inside a landmark.** A screen reader finds them in the region "Pop-ups".
- **A session with no S3 keys sends no S3 request.** The admin pages used to send an unsigned `GET /` that the proxy refused with `403`, and the browser logged it as a console error. Every S3 request now goes through one function that refuses at once, with the same `403` text, when the session holds no keys.
- **The session-expired dialog starts on its first field, and Discard returns focus to the button that opened a classic dialog.**
- **The first press on a Create button with an empty name shows the error and puts the focus on the field.** A blur that a button press causes no longer shows the error line first and moves the button away from under the pointer. The rule drawers of replication and lifecycle focus the first invalid field when **Review & apply** finds an error.
- **Every dialog with typed input asks before it throws the input away.** Esc, Cancel, the close icon, a press outside, the browser Back button and a reload all ask, in the next interface and in every classic dialog that holds fields (a shared `GuardedModal`). A field that is typed into and cleared again, or a dialog with no change, closes with no question, and the question names the dialog.
- **The classic review of a change that makes a bucket public says so.** It warns that anyone on the internet can read the bucket, as the next interface does.
- **The classic upload page asks before it drops files that are listed but not uploaded.** The classic browser offers **Upload files** only for a folder that the user may write into.
- **Smaller fixes of both interfaces.** **Duplicate** suggests a valid name for a source with spaces or a 64 character name. A small stored quota shows its digits, not `0`. **Copy To** and **Move To** refuse the folder that the objects are already in. The public prefix field says that `*` and `?` are not wildcards. A server warning on the Replication page is one plain sentence, and a rule that overlaps itself is named once.
- **The classic object panel reads the object from the bucket in the URL.** Before, it asked the first bucket, so an object of another bucket showed another bucket's data or its delete and download acted on the wrong bucket. A link to an object that does not exist now says so in both interfaces, and the classic panel hides **Delete** for it.
- **The setup wizard masks the secret key in the YAML preview.** The Review step shows `********` with a **Show Secrets** switch in both interfaces, and **Copy** still copies the full text. The wizard does not suggest an `http` endpoint, because the proxy refuses `http` and loopback S3 endpoints in the connection test, and it says so. A public bucket name is checked with the rules of the server, and the wizard says that it does not create the bucket.
- **The setup wizard moves focus.** Focus goes to the step title on every step change, and to the test result, the warnings or the failure after the matching action. In the classic wizard, the apply failure is a note in the page and the Copy button no longer covers the YAML.
- **The classic browser asks to sign in when the keys do not sign in.** The bucket list and the object list say "Sign in to see buckets" with a **Sign in** button, not the raw S3 text.
- **A remembered bucket that no longer exists does not open.** A bare address opens the first usable bucket, and a bucket that the health check flags shows "Backend does not answer" at once. A backend health text is one plain sentence, with no double full stop, and a public prefix with a space gets a note.
- **A replication rule that copies into its own source reads as one plain sentence.** It names the rule and the bucket once.
- **A filesystem backend whose data directory is gone answers "unavailable" at once.** Before, a request for a bucket on it answered `404 NoSuchBucket` until the health check flagged the backend (about 30 seconds), and both interfaces said that the bucket does not exist.
- **The setup wizard fits a phone and keeps its spacing.** The classic step list is one row on a narrow screen, so the first question stays on screen, and the new interface leaves a gap between each caption and its box.
- **A late animation frame no longer moves the keyboard cursor of the object table back to the row before.**
- **A bucket on a closed backend stays in the bucket list.** When the health check closed a backend, for example because its directory was gone, `GET /_/api/admin/buckets` dropped the routed buckets of that backend. The list now keeps each of them, flagged with `unavailable` and the cause of the health verdict. Both interfaces open such a bucket on a page that says the backend does not answer, with a Try Again button.
- **Back closes a dialog with typed input only after a question.** The picker of a bulk copy or move closed at once when the user pressed the browser Back button, and the typed path was lost. It now asks first, as Esc does.
- **A fixed keyboard race in the object browser.** A key pressed right after a render could run the handler of the render before. The arrow keys and Enter now always see the last render.
- **A failed full-backup restore keeps the job state of every rule.** A restore whose config left out a replication or lifecycle rule deleted the rule's rows in the jobs database before the restore was complete. When the restore then failed and rolled back, the rule came back without its pause, cursor and failures, so a paused rule could start to run. The jobs database now learns the rules of the restored config only when the whole restore commits.
- **A full-backup restore that fails puts the config back also when a user secret comes from `${env:…}`.** The rollback of a restore that made the config declarative failed when the boot config took an IAM user secret from the environment, and the backup's config stayed live. A rollback now returns to the mode of the config it puts back. A restore whose IAM database cannot be read before it starts is refused, so a restore never starts without a way back.
- **The admin interfaces read the same on a phone, a tablet and a desktop, and both use the same words.** Tables fold or stack their low-priority columns below a width instead of running off the screen, long object names are cut in the middle so that two versions stay apart, toolbars wrap, and touch targets are at least 44 px. Dates show the day, the time and the time zone in one format everywhere (for example `Dec 17, 2026, 12:24:05 AM GMT+1`); a Share link shows its expiry the same way. A listing of folders opens in natural order (`1.62.0` before `1.610.0`), and the next interface draws 200 rows of a long folder at a time. The banner link that opens the Storage page now reads **Open Storage** in both interfaces (it was **Fix it** in the classic one and **Open Storage Settings** in the next one), the dashboard header says "filesystem storage" and no longer claims one backend, the **Space limits** card names the on-disk cache **Kept reference files** so it differs from the in-memory **Reference cache**, and an empty bucket reads **Empty Bucket**. The Sessions page shows the user name, not the access key ID, and the audit log, the request counts and the sessions count use words in place of internal identifiers. A new lifecycle rule is off in the classic interface too, as in the next interface and on the server; the page warns that an enabled rule waits while its main switch is off. A mixed selection in the Copy and Move dialog reads "1 folder" or "N items", not "1 object".
- **The release, the nightly image job, the builder image and the operator smoke job log in to Docker Hub before `setup-buildx` and before any other pull.** The nightly `Docker image + Helm chart` job failed with `429 Too Many Requests` because `setup-buildx` pulled `moby/buildkit` anonymously. The jobs that run on forks skip the login when the secret is empty.
- **The release scans the image for fixable vulnerabilities before it pushes.** Every image build now gets a new `APT_REFRESH` build argument and pulls fresh base images, so a cached apt layer cannot keep old Debian packages (#217: 2.3.3 shipped libc, libpam, util-linux and zlib CVEs that Debian fixed after the build). `scripts/scan-image.sh` runs trivy on the built image, and a fixable HIGH or CRITICAL finding stops the release. The nightly run does the same scan, so a new Debian fix shows before the release. The advisory ignores for `quick-xml` and `rustls-pemfile` are gone because the lockfile holds no such crate version, and the `marketing` site uses `css-what` 8.1.0.
- **A request that no limit can ever admit gets a final `400 EntityTooLarge`, not a retryable `503 SlowDown`.** The answer names the limit and its setting. A multipart upload whose parts alone are more than one principal can hold of `DGP_MAX_TOTAL_MULTIPART_BYTES` (the larger of its `DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT` and the rest), more than the total itself, or more than `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` is refused at the part that crosses the limit, and `DGP_MAX_MULTIPART_UPLOADS=0` refuses every CreateMultipartUpload the same way. What other principals hold in the same upload counts as held, because it stays held while the upload lives. A refusal that depends on what other uploads hold now, or on parts of the same upload that are still arriving, stays `503 SlowDown`. A part holds whole MiB of the spool, at least one, so many small parts can pass the limit although their bytes do not; the refusal says so. A CopyObject whose source and destination cannot fit the spool together, a part or a copy that cannot fit the share of its backend (`DGP_BACKEND_SHARE_PERCENT`), and the completion of a multipart upload in a bucket that the proxy encrypts whose relay parts and ciphertext cannot fit the spool together are final too; the last one over-committed the spool disk before. The same holds for the re-encrypt job and the reference heal: an object whose ciphertext cannot fit the spool beside its body fails at once with `DGP_SPOOL_MAX_BYTES` in the message, where the job could over-commit the disk or wait. The job decides this from the size of the object, before it reads the body, and never converts such an object; after the conversion window closes, the proxy refuses to read it (an unsealed object in a bucket that encrypts), so raise `DGP_SPOOL_MAX_BYTES` and resume the job before that. Every refusal of a size limit now names the setting that it is: a copy source above `max_passthrough_object_size` names `DGP_MAX_PASSTHROUGH_OBJECT_SIZE`, and a body that does not fit the spool names `DGP_SPOOL_MAX_BYTES`. A request above `max_object_size` (also a CopyObject source or a part above 5 GiB, and a form POST) now says which limit it passed. With a bucket that the proxy encrypts, an explicit `max_object_size` above the largest body that fits the spool beside its ciphertext file (a little under half of the spool budget) warns at start, and `max_object_size: auto` stays the same for every bucket; the `total_multipart` detail of `GET /config` `limits` shows what one principal alone can hold.
- **`scripts/test-prod-config.sh` can no longer write to a remote backend, and it handles declarative IAM.** The script runs the proxy in a network namespace with loopback only (`unshare -rn`, else `sudo -n unshare -n`) and refuses to run when it cannot make one, because the boot probes write to the real backends of encrypted buckets. With `access.iam_mode: declarative` it boots from the backup YAML and skips the restore, which answers `403 iam_declarative`. It also checks public prefixes, lifecycle and replication rule fields, encryption modes and key ids, OIDC provider fields and group mapping rules, as the admin API returns them.
- **The storage status no longer says "paused" for a disk that a write could free.** The check counted cached files as used space, but a write evicts them before it is refused. It now counts only the space that no cache can give back, so the status agrees with the answer of a real write.
- **An import of YAML no longer writes over a change that came after its check.** The settings YAML import reads the version of the config document before its dry run and sends it as `If-Match` with the apply. The full IAM import does the same with the version of the whole IAM set: `declarative-iam-validate` returns `version`, and `declarative-iam-apply` answers `409 stale_version` when a user, group, group membership, provider, mapping rule or external identity changed after the check. A request without `If-Match` is not checked. Before, a user that was created after the check was deleted by the apply, and it was not in the counts that the page had shown.
- **A verify run that has not completed no longer shows result counts.** Until the run completes, its counters are the scan, so "compared", "match" and "differ" were wrong. The Jobs pages now show "read" until the run completes.
- **The encryption dialogs build their review from the state that they read.** The body, the confirmation headers and the shown "from" setting came from the page, while the version came from a fresh read, so a route change by another admin in between was overwritten.
- **The refusal of the key claim no longer names the bucket and a key to a job.** A job gate, a rule run and the admin lists now read one fixed text when this instance refuses writes because a bucket holds objects sealed with a key that it does not have. The detail stays in the log.
- **Lifecycle rules, ranged reads, Verify and multi-backend routing now follow `opaque_etag` in every path (#130).** A lifecycle expiry or transition of a passthrough object in an `opaque_etag` bucket now matches the listed ETag as well as the read one. A ranged read of an object that was stored before the encryption started shows the stored ETag. Verify reads a checksum file (`.sha1`, `.sha256`, `.sha512`) of such a bucket by its metadata. A bucket that the router cannot place shows the stored ETag when any backend of the router does, and a write with a pending receipt returns no ETag of its own.
- **The witness names what differs, and a manifest read stops at its size limit (#129).** The hint "the same key id names another key" appears only when the key check value differs. A manifest answer with no length header is now cut at 8 MiB.
- **A bucket name that another bucket lists in `previous_locations` can no longer become a bucket (#131).** The proxy refuses every write to a bucket of that name (`PutObject`, `CopyObject`, multipart from its start and form upload) with the final `409 InvalidBucketState`, and `CreateBucket` with `409 BucketAlreadyExists`, on every backend that has a proxy key, from the first start on. A replication rule, a lifecycle transition or a job that writes into the name fails with the same text instead of waiting, and neither a lifecycle transition nor a resumed bulk move deletes a source because the old bucket holds an identical copy. A replication or lifecycle destination that is a listed name is now a config error. Every proxy that holds a key of the same backend must carry the entry. Reads and deletes still work, so the old bucket stays readable until the copy is verified. A config apply that lists an existing bucket only warns. Two names of one real bucket may list the same old name.
- **A key rotation of the config DB re-signs a witness entry only when it is this node's own intent.** An entry of another intent, or one whose counter is ahead of the server clock, stays signed by the previous key only.
- **A bucket that gets its own key keeps an inherited `opaque_etag`.** The admin UI names the flag in the new block, in the encryption change of a bucket and in the create of a bucket.
- **The part ETags of an upload in progress show the MD5 of the uploader's part, on purpose.** The reference page of encryption names this exception.
- **One read before a rollback verdict of the encryption witness.** A read of the sync bucket that looks like a rollback is read once more, so a store that lags behind a write no longer makes the instances refuse writes for a poll.
- **A saved IAM change reaches the peers and the audit log also when the live index cannot be rebuilt.** The requests that change groups, group members, mapping rules and OAuth providers, that restore an IAM backup or that import IAM YAML answered `500` before the config sync and the audit entry ran. A key rotation and a user delete wrote no audit entry in that case. The answer is still `500`.
- **A refused dry run of a config section no longer says "Failed to apply".** The error now starts with `Section '<name>' refused (no state changed):`, for a dry run and for an apply.
- **The rule editor tells the truth about a rename together with the on/off switch.** It said that the rule becomes a new one and loses its run history, and it refused the change for a paused rule. The proxy keeps the pause and the history, and the page now says so.
- **The rule editor no longer promises a run of a paused rule.** It gave the time of the next run. The page now says that no scheduled run starts until you resume the rule.
- **The Logs page says that a long text is cut.** A text over 2048 bytes is cut in the log ring. The page said that lines show as the proxy wrote them.
- **A requeued event gets all its attempts.** A requeue kept the used attempts, so one more failure failed the event again. The automatic cleanup could also delete a failed event within seconds of its last attempt, when the write that made it was older than 24 hours. The age now counts from the failure.
- **Two admins who edit different advanced settings no longer block each other.** A change of the cache settings made the open event delivery page answer `409`. A section update of `advanced` now conflicts only when a field that it sends changed.
- **The refusal of a private or `http://` event receiver names the destination and the right remedy.** When the change itself turned `allow_local` off, the message told the admin to turn it on.
- **A renamed rule keeps its pause.** A rename dropped the pause and the run history, so a paused rule that deletes objects ran again. A rename without other edits now keeps both.
- **An edited rule no longer runs to its end with the old settings.** A run compares its rule with the live configuration and stops when the rule was changed or switched off.
- **A validate shows the lockout refusal of the apply.** A dry run of a change that takes S3 from a credential to none answered `200`, and only the apply refused it. Both now answer `422`.
- **A slow log stream no longer loses lines without a notice.** After a lag, the stream used to send one `lagged` event. It now makes up the lines from the ring and sends `gap` only for lines that the ring dropped.
- **A long name in a list no longer blanks the page.** A name that is too long for its column is shown with its middle cut. When the whole name did not fit but the cut name did, the admin UI switched between the two forms without end, and the page went blank. This happened on the Jobs page when a new run appeared. The name now stays cut at a width where the whole name did not fit.
- **The Jobs page shows a new job at once.** A migrate, re-encrypt or metadata backfill that starts from its dialog now refreshes the list of runs. Before, the new run appeared only at the next refresh, up to 10 seconds later.
- **The conditions how-to refused a listing with the wrong rule.** [How to restrict access with conditions](docs/product/how-to/restrict-access-with-conditions.md) wrote a `StringNotLike` Deny of listings on the resource `db-archive/*`. The proxy checks a listing against the bucket itself, so that rule never matched, and a listing of `home/` passed (filtered to the user's keys) instead of being refused. The example now names the bucket `db-archive`.
- **A section update refuses a log filter that does not parse.** Only the full-document apply checked `log_level`, so a section update could write a bad filter to the config file, and the next start ignored it. A section update now answers `400` for it, also when `RUST_LOG` or `DGP_LOG_LEVEL` sets the running filter.
- **The file browser lists a folder once when it opens.** When the user's identity arrived after the first listing, the browser listed the whole folder again (up to 10 pages) only to add the folders that the user can write to but that hold no objects. It now adds them without a second listing.
- **`/_/ready` sees an outage when it probes the backends itself.** Without recent verdicts of the health loop, the readiness check lists the buckets of the backends. That listing went through the router, which uses the last bucket list of a backend that does not answer, so the check answered ready while every backend was down. The check now asks every backend directly, and it answers not ready when no backend answers.
- **A proxy with one backend knows where every bucket lives.** The disk and atomic-write gates read the backend of a bucket from the router. Before the router resolved the bucket, they waved the write through. With one backend, the router now names that backend at once, with no request to the storage.
- **A lifecycle run that a maintenance job stops during its deletes ends `deferred`.** The run stops between two deletes when a re-encrypt or migrate job gates a write bucket. It ended `completed`, so the deletes that it did not do waited for the next scheduled run. Now it ends `deferred` and is due again one minute later.
- **A scan during which a key was written and then deleted no longer makes the usage counter trusted.** The quota trusts a counter that a scan set while no write changed the bucket. The check looked at the net change during the scan, so a PUT and a DELETE of one key (or a DELETE and a PUT back) counted as no change, and the counter kept the object that the listing saw between them, or missed it. The quota then judged writes against a wrong total until the next change. Now any change during the scan leaves the counter untrusted, and the next scan of the quota tries again.
- **The formats table in the docs.** A card tints as a whole on hover, the dropdowns of the website show their arrow inside the field, and the filter box and dropdowns fill the width of the table.
- **The classic admin pages no longer state false server facts (#223).** The Jobs and Rules pages said that a kill stops transfers at once and that a stop waits for the next safe point, also for a job that was only queued; they now say what each kind of run does. Delivered retention `0s` no longer reads as "kept until pruned", and the Event Log says when events are recorded and when an event fails for good. The Credentials page says that the bootstrap pair signs only while no IAM user exists. The Admission form no longer calls its 4096-character message limit a server rule, and says what the anonymous grant allows. The Trace help no longer says that the test follows the rules of real traffic: it cannot check a signature. The classic Logs page now notices a proxy restart (`boot_id`) and says when lines are cut or not sent.
- **The new interface has 44 px touch targets in the sidebar and the header on a tablet.** The tree rows and the Objects, Dashboard and Settings links were 36 to 40 px high on a touch screen at 1024 px. A dropdown row and a checkbox row were 24 to 32 px. All are now 44 px on a coarse pointer.
- **Stop on a bucket page asks with the right words.** The new interface took the text of the old page: "The job stops at the next safe point". The proxy has no such point. A delete, copy or move stops after its current page, a migration undoes its copies before the switch-over, and a waiting job ends at once. The page now uses the texts of the Jobs page.
- **Stop Run of a replication rule no longer says that the transfers in progress finish.** The run stops in about a second and cancels the copies in transfer. The cursor is saved every few objects, so the next run checks again the objects it handled since the last save. The live counts of a rule say that they are of this instance, and that a delete is no copy.
- **System Logs draws only the lines near the screen.** The new page put up to 2,000 lines in the page at once. The browser now skips the lines far from the screen; find in page and the open line of a row still work.
- **A toast no longer covers the bottom bar of the new interface on a phone.** At 390 px the toast hid the view switcher and the action bar of a selection. It now rises above the bar that shows, also when the bar appears while the toast is up.
- **Sign Out no longer leaves the first user's data in the page cache.** The config, users, jobs and logs that one admin read stayed in memory when the next user signed in without a reload. A sign-out, an expired session and a change from one identity to another now empty the whole query cache, and a sign-out also forgets the last bucket. A guard lists every module-level cache and `let` of the interface.
- **A new sign-in after an expired session no longer shows what another admin read.** When a different admin signed in through the "Your session expired" dialog, the page kept the data and the S3 keys of the first one. The dialog now changes both. A change that the first admin started does not run under the name of the second: the page says so, and the second admin can do the step again.
- **Sign Out ends the session in every open tab.** The other tabs kept the S3 keys in memory and could still list and change objects until a reload.
- **The audit log names the groups that mapping rules give.** A login through an identity provider, and a sync of the memberships (`POST /_/api/admin/ext-auth/sync-memberships`), added users to groups with no audit entry. Each addition is now an `add_member` entry: `traffic` for a login, `record` for the sync.
- **A rule of Replication or Lifecycle has a URL.** `?rule=<name>` opens its editor, or says that no such rule exists. The old Jobs link `?job=replication:<rule>` (and lifecycle) opens that rule.
- **A stopped upload is an alert in the new interface.** The banner for a full disk or an unreachable backend now has the role `alert` in red; a disk that only fills up stays a status. After a save of the largest file, the Storage status reads again at once, not at the next check 30 seconds later.
- **Focus returns to the control that opened a dialog, a drawer, a menu or an Undo.** One rule in the shared focus code now covers every one of them, also when the opener was re-drawn while the dialog was open (the Filter button, a toolbar button after a cancelled bulk delete, the row menu after Undo). When the opener is gone, focus goes to the nearest control of the same list: after the last group of a user is removed, to "Add to Group…". A dialog that opens from a menu starts on its first field.
- **A dismissed banner, an added row and a failed submit keep focus on the page.** Dismissing a tip moves focus to the page heading. "Add header", "Add resource", "Add destination", "New provider" and the bucket "Add" row move focus to the new field. A form that fails its check moves focus to the first invalid field.
- **Every drawer has an accessible name, scroll areas can take focus, and the docs have one heading.** The Settings, Docs, bucket and run drawers are named. A scrollable table or code block is a keyboard stop with a name. A table with an empty header row has no header row. An image in the docs has a caption instead of a repeated alternative text. An open document no longer adds a second level-1 heading, and opening another document moves focus to its title. The missing-bucket page uses a level-2 heading.
- **Contrast of the error colour and the docs outline.** The error colour of the Instrument light and Windows XP light themes reaches 4.5:1 as text on every surface. The third-level links in the docs outline no longer fade with `opacity`.
- **Tab titles name the page.** A run, a Settings item, the setup wizard and a missing page each have their own title, and the Settings page no longer repeats its name in the level-1 heading.
- **Long names keep their end in both interfaces.** A name that does not fit is cut in the middle, and the cut keeps the spaces next to it and the whole file extension (`release notes … final.pdf`). A name in the documentation tree wraps in place of a cut.
- **The phone and tablet layouts are tidier.** The disk banner takes one row, the classic header wraps and the menu button stays free, the breadcrumb sits on its own row, and the Users and Groups lists are not capped in height while no row is open. The Users and Groups tables are wider, a page title no longer breaks inside a word, and the event log table stacks its columns below 1320 px in place of a sideways scroll. In the classic interface every control is at least 24 px high and wide on a touch screen.
- **The disk banner has one state in both interfaces.** The file browser banner can now be dismissed, like the one on the settings pages, and a dismissal holds in both. Every banner text ends in a full stop, and the note that stored bytes exceed the original bytes reads the same on the dashboard and in the savings panel.
- **Counts and order are honest.** The delete-bucket dialog uses the bucket counter when the listing is cut short, a listing that the user may not browse shows no object count, and search results sort in natural order (`1.62.0` before `1.610.0`).
- **Job states and backend names keep their case.** The last job of a bucket reads **Completed** or **Failed**, and a backend name shows as it is written.
- **A sign-in or a page load makes no console error for an expected refusal.** The UI no longer sends a request that it knows the proxy will refuse with 401 or 403: it asks the public `whoami` before it probes a session, and it checks that a user is an admin before it sends `login-as`.
- **The classic IAM strip and the sidebar of the next interface use plain words.** The classic strip shows the YAML key only as a hover title, and the sidebar rows of the next interface read as their page titles (**Audit Log**, **Event Log**).
- **The classic Users and Groups lists no longer show "Full admin" for a user who is denied.** One rule, `accessState`, now serves both interfaces: a Deny of every action on every resource wins and the row reads "Everything denied"; "Full admin" needs an unconditional Allow of everything and no Deny.
- **A user who is not an administrator sees no Settings entry in the shortcut lists**, and the Settings shortcut does nothing for them.
- **An account with no visible bucket gets one clear message** in both interfaces on the file browser and upload pages, and a listing fault no longer replaces it.
- **Focus is never lost to the page body** after sign-in (it goes to the page title) and while a backend connection test runs. The classic drawers of a new rule and of the settings navigation start on their first field or control.
- **Scroll areas of the docs have unique names** that include their section, and the text of a loading button keeps 4.5:1 contrast.
- **The classic interface follows the new one in small things.** The button rows of the YAML dialogs wrap on a phone, the disk banner can be dismissed, Esc clears the object filter, field labels show the YAML path only as a hover title, and the clear icons, row boxes and the collapsed breadcrumb are at least 24 px on a touch screen.
- **Cut names show one ellipsis, the Users list puts the status under the name on a phone, and the tab titles of the new interface use the title case of the page titles.**
- **The Settings gate of a proxy with open access no longer says that someone is signed in.**
- **The bucket and prefix fields of a replication rule are named by their visible label only.** They no longer carry a `title`, which a screen reader reported as the only label.

## v2.3.3 — 2026-11-30

### Changed

- **ZIP-based formats are on the built-in delta list.** The proxy now tries a delta for 35 more file types that are ZIP archives under the hood: packages (`aar`, `xapk`, `apks`, `egg`, `snupkg`, `crx`, `hpi`, `jpi`, `appx`, `msix`, `appxbundle`, `msixbundle`, `llamafile`, `keras`) and documents (`docx`, `docm`, `dotx`, `xlsx`, `xlsm`, `xltx`, `pptx`, `pptm`, `potx`, `vsdx`, `odt`, `ods`, `odp`, `odg`, `pages`, `numbers`, `epub`, `usdz`, `3mf`, `sketch`, `kmz`). ZIP compresses each member on its own, so the members that did not change keep their bytes. A delta that is not small enough is still stored whole (`max_delta_ratio`), so a type that deltas poorly costs codec time, never bytes. Objects stored before the upgrade stay as they are. Apple Keynote (`key`) is not on the list, because `.key` also names TLS and SSH private keys. A bucket that wants the old behaviour removes the types with `delta_extensions: {remove: [...]}`.
- **gzip files are on the built-in delta list (`gz`, `tgz`).** A file made with `gzip --rsyncable` or `pigz --rsyncable` deltas well: in a test with two versions of a source tree, an rsyncable `.tar.gz` took 18.3 MB in the bucket, a `.tar` took 36.6 MB and a plain `.tar.gz` took 35.9 MB. The delta of a plain gzip file is too large to keep, so the proxy stores that file whole, as before, after the time of one delta attempt. A bucket that wants the old behaviour removes the types with `delta_extensions: {remove: [gz, tgz]}`.

### Added

- **A file formats reference, and a notice for compressed files in the file browser.** The new page [File formats and delta compression](docs/product/reference/file-formats.md) lists more than 200 formats with their extensions, the industries that use them (games and 3D, architecture and CAD, geospatial, AI and ML, science and health, media, embedded and others), what is inside each one and how well it deltas, including the formats that are ZIP files under the hood (JAR, APK, wheels, PyTorch models, Office documents). A lib test fails when the page and the built-in list of delta-eligible types disagree. The file browser shows a quiet notice in a folder where the proxy stored three or more compressed archives or packages whole (plain `.gz` files, `.bz2`, `.xz`, `.zst`, `.7z`, `.deb`, `.rpm` and others). The notice recommends `gzip --rsyncable` or ZIP, links the page and can be dismissed for the folder. A gzip file that the proxy stored as a delta does not count.
- **Long docs tables have a filter box.** A table with 20 or more rows, in the docs viewer of the product and on the website, has a filter box that hides the rows without every word that you type. A table with a **Kind** or **Industry** column also has a dropdown for each one.

### Fixed

- **The Kubernetes operator uses `kube` 4.2.1 (RUSTSEC-2026-0600).** `kube-client` 4.2.0 with the `openssl-tls` connector trusted the default CA store of OpenSSL in addition to the configured cluster CA.
- **`/_/metrics` exports the process metrics (Linux).** The standard process collector exports a `process_start_time_seconds`, and the proxy has its own metric with that name. The registry refused the whole collector, and the proxy ignored the refusal, so `process_resident_memory_bytes`, `process_cpu_seconds_total`, `process_open_fds` and `process_threads` were never exported. The proxy now registers the collector without that one metric. `process_resident_memory_bytes` is the current memory of the proxy alone, while a container memory chart also counts the page cache of the files that the proxy reads.

## v2.3.2 — 2026-11-24

### Added

- **A Storage card, an admin banner and plain upload refusals (issue #204).** The **System** page now starts with a **Storage** card. When the disks are fine, it says "Storage is healthy" and the largest file that you can upload. When a disk is filling up, or uploads are paused, it says what is wrong and what to do, with one line for each full backend disk. Every admin page shows a banner with a **Fix it** link to the card while a disk is filling up or uploads are paused, and shows nothing otherwise. The file browser now says "Uploads are paused. The server's disk is full. Try again later." when the proxy refuses an upload or a copy with the reason `uploads-paused`, and "This file is too large. The limit is …" for a file above the limit. The upload page now reads the largest file from the storage status for every signed-in user, so a user who is not an admin gets the size check before the upload starts too.
- **`GET /_/api/admin/storage/status` says whether the disks can take uploads (issue #204).** Any valid session can read it, and the answer depends on the session. An admin session gets the full status: `state` is one of `checking`, `healthy`, `filling_up`, `large_paused` or `backend_paused`, with `largest_file` in bytes. `filling_up` names the tightest disk (`disk.path`, `disk.free_bytes`, `disk.total_bytes`). `large_paused` means that the spool refuses new writes, and names the disk. While large uploads are paused, a single PUT at or under the spool threshold still passes, and a new multipart upload of any size is refused. `backend_paused` lists every filesystem backend whose disk is critical (`name`, `path`, `free_bytes`) and says in `large_uploads_paused` whether the spool refuses too. When the spool refuses because its budget is in use, the figures are live and `measured_secs_ago` is `null`; otherwise `measured_secs_ago` is the age of the disk reports. The poll never evicts cached files. Any other session, such as a browser session of an IAM user, gets only `largest_file` and `uploads_paused`, with no path, no backend name and no free-space figure. `uploads_paused` is true only when the spool refuses, because a full backend disk may not hold that user's buckets.

### Changed

- **The largest-file limit is one choice inside the Storage card.** The **Object size limit** card is gone from the Buckets page. On the System page, the **Change the limit** link of the **Storage** card opens the choice in that card: **Automatic**, or **Set a limit** with a number of GiB. The setting `advanced.max_object_size` is the same. When the environment variable `DGP_MAX_OBJECT_SIZE` sets the limit, the choice is read-only and names the variable. The unsaved-changes mark and the keyboard shortcut for apply now belong to **System**.
- **Every settings page starts at the same left edge.** A narrow page was centred and a wide page was not, so the content moved sideways between pages. Every page now starts at the edge of the page header, and a narrow page ends earlier on the right. In a backend card the facts start at the edge of the card.
- **Every settings card has one left edge.** The icon and the title of a card share the first line, and the description starts at the edge of the card, where the fields start. Before, the description sat beside the icon, so each card had two left edges.
- **The cards of the System page have one gap between them.** A hidden unsaved-changes bar added a second gap above each editable card, and the last field of a card added empty space under it. Both are gone.
- **A refusal for a full disk says so, names no path and has a reason header (issue #204).** While the disk of the spool directory is at level high or critical, or the disk of a filesystem backend is at level critical, or (on Kubernetes, a tmpfs or a disk that the proxy cannot measure) running requests reserved nearly all of the spool budget, the proxy now answers a new upload with `503 ServiceUnavailable`, not `503 SlowDown`. The text is always "Uploads are paused because the server's disk is full. Retry later.", and the response has the header `x-deltaglider-reason: uploads-paused` (browsers can read it). The old text named the spool directory and the free space, and a user who is not an admin could read it through the bulk copy and move of the file browser. The path and the free space now go to the proxy log only, once when a level changes. The bulk copy and move of the file browser return the same text with `reason: "uploads-paused"` in the JSON error and in each failed item. A client that matched `SlowDown` for this case must match the header or `ServiceUnavailable`. The bulk copy and move answer has the `x-deltaglider-reason` header too. Jobs still wait for the disk, as before. [Troubleshooting](docs/product/how-to/troubleshooting.md#uploads-are-paused-because-the-disk-is-full) has a new entry for this case.
- **Heal metadata converts the deltas that the old Python toolchain wrote.** Such a delta names its reference only in the metadata name `dg-ref-key`. The job gives it `dg-ref-path` and `dg-note: delta` and removes `dg-ref-key`. It rewrites only the metadata, with a server-side copy that is conditional on the ETag that it read, and it holds the write lock of the object. A converted delta counts as done, and a delta that is already current counts as skipped. Run Heal metadata on each bucket that holds such deltas: a later release will stop reading `dg-ref-key`.

### Fixed

- **The `cookie` crate is 0.18.3 (RUSTSEC-2026-0594).** The HTTP client of the proxy now uses a `cookie` release in which private cookie nonces cannot repeat in a process that forks. The proxy does not use private cookies, so no request was at risk.
- **An audit log line is bounded.** Each field of an audit entry is cut at 2048 bytes, and the line says how many bytes it left out. Before, a request that named a very long key (for example a 1 MiB key in a `DeleteObjects` body) wrote the whole key to the log and kept it in the audit list.

## v2.3.1 — 2026-11-22

### Added

- **The proxy keeps the reference files of delta folders on its disk.** A GET of a delta object needs the reference of its folder. The proxy now keeps each verified reference in `<spool dir>/references`, with no time limit and across restarts, so a later GET sends no request for the reference to the backend. The size of this cache follows from the other limits: 16 references of the largest size (the lower of `max_object_size` and the delta ceiling), and at most a third of the spool budget. `DGP_REFERENCE_CACHE_MAX_BYTES` sets it by hand, and `0` turns it off. The proxy removes kept references before it refuses or delays another request for spool space. It keeps references of S3 backends only, and never those of a bucket that can hold an object that the proxy encrypted. A change of the encryption settings deletes every kept reference, and a deleted reference takes its kept file with it. See [Auto-sized limits](docs/product/reference/configuration.md#auto-sized-limits).
- A new **Space limits** card on the System page shows every derived space limit (spool budget, multipart limits, largest object, delta ceilings, reference cache) with its source and how the proxy found it. The boot log line and `GET /_/api/admin/config` `limits.reference_cache` show the reference cache too.

### Fixed

- A download of a delta object no longer fails with `503` when the backend stops in the middle of the reference and then does not answer the first resume request (issue #200). A resume request that gets no answer, a `408`, a `429` or a `5xx` now uses one of the three resumes, and the next resume follows. Before, the first such request ended the read.
- A cached file in the spool no longer counts against new uploads on a tmpfs or under Kubernetes: the proxy removes cached files before it refuses a write for the use of the spool budget.

## v2.3.0 — 2026-11-21

### Upgrade steps for the next release

- **SigV2 requests are refused.** A request with `AWSAccessKeyId` and `Signature` query parameters, or with an `Authorization: AWS …` header, gets `400 InvalidArgument`. Sign with SigV4.
- **A request must sign every `x-amz-*` header that it sends.** A presigned request or a header-signed request with an `x-amz-*` header outside its signed-header list gets `403 AccessDenied`, as on AWS. The header `x-amz-cf-id` is exempt.
- **An anonymous request runs only `GetObject`, `HeadObject`, `ListObjects` and `ListObjectsV2`.** Every other operation on a public prefix, for example `HeadBucket` or a list of multipart uploads, gets `403`.
- **A write is refused when a path segment of its key is a reserved name.** The reserved names are `reference.bin`, a name that ends in `.delta`, `.dg`, `.dg-folder-marker` and a name that starts with `.dg-tmp.`, in any letter case. The answer is `400 InvalidArgument`. A read, a listing and a delete of an existing key keep working. Before you upgrade, give such keys another name if you write to them. On a filesystem destination, a replication or migration records a key whose folder has such a name as failed, and a migration stops before its switch and names the keys.
- **A key of more than 1024 bytes in the URL path is refused for every method**, and so is a `prefix`, `start-after`, `marker`, `key-marker` or `delimiter` of more than 1024 bytes. A user who is not an administrator can no longer read an existing object with a longer key. An administrator takes it away with `DeleteObjects` or the admin bulk delete.
- **Admission rules decide per object.** A `deny` or `reject` rule with a `bucket`, a `path_glob` or a `method` now also applies to the source of a copy, to each key of `DeleteObjects`, to the key of a browser form upload, to the entries of the admin bulk and ZIP endpoints, and to the keys in a listing. A `path_glob` is matched against object keys, never against the text of a request. For these objects `method` names the effect: a read is `GET` or `HEAD`, a delete is `DELETE`, a write is `PUT`. A rule with a `bucket` or a `path_glob` that names `GET` now also refuses `HEAD`, and the reverse. Only a `deny` rule hides a key from a listing. Check your rules with the trace endpoint.
- **An `allow-anonymous` rule with a `path_glob` lists only the keys that the glob matches.**
- **An `email_regex` mapping rule matches the whole address.** A rule that relied on a match inside the address must add `.*`. At start, the proxy logs one warning for each stored rule that is not anchored at both ends.
- **A field of the config file that holds a `${env:NAME}` reference cannot be changed through the admin API or the GUI.** The same holds for the address fields next to a credential that the proxy sends in clear: the webhook URLs next to a header from the environment, and the issuer, type and network policy of an OIDC provider whose client secret comes from the environment. Change these in the config file and restart. To store the text `${env:NAME}` itself, write `$${env:NAME}`. Before you upgrade, search the stored config file for `${env:` at fields that you did not write: release 2.2.5 stored such admin-typed text unescaped, and the new release reads it as a reference.
- **`DGP_CONFIG_ENV_ALLOWLIST` names are accepted only as an S3 backend secret or an encryption key.**
- **A change of the issuer, the type or the network policy of an OIDC provider clears its stored client secret** unless the same request carries the secret. Type the secret again when you move a provider.
- **A full backup restore replaces the bootstrap password only from a session that logged in with the bootstrap password.** Another admin session keeps the running password, and the answer says so.
- **A delete job that runs during the upgrade fails.** Start the delete again. A delete job now stops when the admin who started it is disabled or demoted.
- **`max_object_size: auto` is lower.** It is the lower of the per-upload limit and what one principal can hold of the multipart total: 37.5 % of the spool budget with the defaults, where it was 50 %. Set `max_object_size` if you need more.
- **Shared budgets have a share for each principal** (an access key; all anonymous requests count as one principal). One principal can hold at most 75 % of the open multipart uploads and of the multipart part bytes while others are idle, and every other principal always reaches 25 %. All downloads of large delta objects together hold at most 75 % of the spool, so uploads keep 25 %. A request above a limit gets `503 SlowDown` at once. An upload that needs more than the 25 % can get `503 SlowDown` while downloads hold their part. See [Rate limits](docs/product/reference/rate-limits.md).
- **A download of a large delta object must keep a minimum speed.** The client must take 64 KiB in each 60 s, and more for a large response, so that the response ends within about 6 h. A slower download is cut, and the client resumes it with a range request.
- **One client address can hold at most a quarter of the connections.** Behind a reverse proxy, set `DGP_TRUSTED_PROXY_CIDRS` to the address of the reverse proxy, or raise `DGP_MAX_CONNECTIONS_PER_IP`. Otherwise connections above the limit are closed and the reverse proxy answers `502`.
- **Operator:** the router drops the `X-Forwarded-For`, `Forwarded` and `X-Real-IP` headers that a client sends. A deployment with a trusted layer-7 proxy in front of the router sets `spec.router.trustClientForwardedFor: true`. Apply `deploy/crd.yaml` again.
- **A restart no longer starts the encryption of a bucket from a sample of 100 objects.** It scans the whole bucket first, with one `HEAD` request for each object, and reads of the objects that are not yet encrypted fail until the scan ends. For a large bucket, start the conversion with a config apply or with `POST /_/api/admin/jobs/reencrypt`. A bucket that the proxy already encrypted gets no conversion at a restart.

### Added

- `DGP_MAX_CONNECTIONS_PER_IP`, `DGP_H2_IDLE_TIMEOUT_SECS`, `DGP_RESPONSE_STALL_SECS`, `DGP_RESPONSE_MAX_HOLD_SECS`, `DGP_SPOOL_READ_MAX_PERCENT`, `DGP_SPOOL_READ_SHARE_PERCENT` and `DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT`. See [Configuration](docs/product/reference/configuration.md).
- `POST /_/api/admin/config/sync-floor/reset` forgets the config-sync generation floor of this node after you move or restore the sync bucket.
- The operator setting `spec.router.trustClientForwardedFor`.

### Fixed

- An HTTP/2 connection that sends no request is closed after the header timeout, and one that is idle after `DGP_H2_IDLE_TIMEOUT_SECS` (120 s). Before, such connections stayed open and could take every connection of the listener.
- A presigned upload link can no longer copy another object: an unsigned `x-amz-copy-source` header is refused.
- An unknown or disabled access key gets the same answer as a wrong secret, also for a path that does not decode. The proxy shows `AccessDenied` only after it verified the signature.
- A failed signature waits outside the request slots, also during a lockout. A request whose signature verifies is never refused or delayed by the limiter, so a lockout for an access key no longer blocks its owner.
- The stored content type of a browser form upload comes only from the `Content-Type` form field, never from the file part. A refused form upload now gets its answer after the proxy read the rest of the request, where before the browser could see a reset connection.
- A long `prefix` no longer costs seconds of CPU: policy patterns are matched in one linear pass.
- A client that does not read its downloads no longer holds the spool space of other users, and one user can no longer take all multipart uploads.
- A storage writer can no longer make a restart serve and encrypt an object that it replaced with plaintext, by adding objects that hide the encrypted ones from the start-up check.
- A config-sync node with no merge base refuses a synced copy that is older than its last confirmed copy.
- A copy to a key with a reserved folder name no longer creates a folder that stops later delta uploads, and a key such as `REFERENCE.BIN` can no longer replace the baseline of a folder on a case-insensitive disk.
- A bucket migration, an added backend and a key rotation keep the `${env:NAME}` reference of a field that they copy, so the config file and the backups never hold that value in clear. A failed backup restore puts the previous config back.

### Changed

- The released binary and the Docker image are smaller: the binary goes from 110.7 MB to 53.3 MB, and the compressed image from 80.5 MB to 66.0 MB. The shipped builds use a new `dist` build profile (fat LTO, one codegen unit, stripped symbols, size-optimised code with the hash, cipher, checksum and compression code kept at full speed). Benchmarks of the codec and of a 64 MiB upload and download show no measurable slowdown.

## v2.2.5 — 2026-11-19

### Changed

- The proxy builds with Rust 1.100.0.

### Fixed

- While the disk is at the high or critical level, Heal metadata skips a reference that it would rewrite, because the rewrite needs new disk space, and logs a warning. It records no failure, and a later run heals the reference.
- On an S3 backend, a LIST with a delimiter that occurs inside the suffix `.delta` (for example `.` or `l`) now groups common prefixes by the original key, as the filesystem backend does. Before, the proxy returned a prefix of the stored name (`d/y.` for the delta `d/y.delta`) and could hide an object such as `a/x.zip`. Such a LIST can cost more backend requests. With such a delimiter, a folder that holds only the proxy's own files is now hidden, as on the filesystem backend; with `/` it is still shown.
- Windows XP style: the file details header keeps the layout of the other styles, and only its look changes. The Luna title bar holds the icon, the file name on one line and the close button; the full object key is under it. Before, a long file name broke out of the title bar, and the key was cut to one line.
- A background copy of replication or lifecycle now holds its write count until its final write has returned. The final write is the store, the multipart complete, or the delta ship with its reference seed. It runs in its own task, so a copy that is cut (object timeout, killed run, lost lease, shutdown) can no longer end the count while that write can still land. Before, a maintenance job could read a drained bucket and start while such a write was still pending. A cut copy no longer aborts a multipart upload whose complete is already sent.
- A client CopyObject, a client PutObject, the admin bulk copy and move, and the deletes of lifecycle, replication mirror and the admin bulk delete now hold their write count until their final write or DELETE has returned. The write runs in its own task, so a request or run that is dropped (the browser closes, the connection ends, the run is cut) can no longer end the count while the write can still land. Before, a maintenance job could read a drained bucket and start while such a write was still pending. The commit entry points of the engine now require a proof that only the shared commit helper makes, so a new commit point that skips the helper does not compile. The delete of an orphan reference.bin and the form POST upload are not yet counted this way.

## v2.2.4 — 2026-11-18

### Upgrade steps for the next release

- Before you upgrade, copy each object that you need from a key below a `.dg` directory to another key. The new release answers `400` for such a key. See [Upgrade](docs/product/how-to/upgrade.md).
- **A dropped `CompleteMultipartUpload` or `DeleteObjects` request stops its work; the client retries.** A dropped Complete leaves the upload open, and the retry completes it. When the backend had already stored the object, the retry finds it by the upload id that the object carries, confirms it and answers `200`. The `ObjectCreated` event of a Complete that a client cut can be lost, as for `DeleteObjects`. A `DeleteObjects` cut between a delete and its event loses that event (a replication walk repairs mirror deletes). A stop no longer waits 15 seconds for detached work, so it takes up to 40 seconds. Keep `terminationGracePeriodSeconds` and `stop_grace_period` at 60 seconds: the Kubernetes default of 30 seconds is shorter than a stop. See [Upgrade](docs/product/how-to/upgrade.md).
- A file named `.tmpAb12Cd` (a temporary name of releases before 2.0) in a filesystem data directory is now a listed object and is never swept. Remove such files by hand if you do not need them.
- **The old reference format and the Python-toolchain metadata names are gone.** Before you upgrade, on v2.2.3: run `POST /_/api/admin/migrate` for each bucket until it answers `migrated: 0`. After the upgrade, `POST /_/api/admin/migrate` answers `404` (the bucket migrate job, `POST /_/api/admin/buckets/:bucket/migrate`, stays). The proxy no longer reads the unprefixed metadata names `tool`, `original-name`, `source-name`, `file-sha256`, `file-size`, `created-at`, `note`, `ref-path`, `ref-key`, `ref-sha256`, `delta-size` and `delta-cmd`, or the note `zero-diff*`. An object that an old toolchain stored with only those names is served as a plain object, with its stored bytes. The name `dg-ref-key` is still read as the reference path of a delta, for deltas that the old toolchain wrote; a later release will drop it after a conversion job.
- **A config DB that only the bootstrap password hash opens is no longer migrated.** Releases before 2.0 encrypted `deltaglider_config.db` with the hash. Start release 2.2.3 once with `DGP_CONFIG_DB_KEY` set (or with the key file), so that it re-encrypts the database; then upgrade. A database that only the hash opens is now kept as `deltaglider_config.db.bak` and the S3 API stays locked. `DGP_CONFIG_DB_ACCEPT_LEGACY_SYNC` is removed, and the recovery wizard (`POST /_/api/admin/recover-db`) accepts a config DB key only: its answer no longer has `key_kind`, `correct_hash` or `correct_hash_base64`. `--set-bootstrap-password` no longer re-encrypts the database; it only writes the hash.
- **`DGP_ADMIN_PASSWORD_HASH`, `.deltaglider_admin_hash` and the YAML key `admin_password_hash` are no longer read.** Use `DGP_BOOTSTRAP_PASSWORD_HASH`, `.deltaglider_bootstrap_hash` and `advanced.bootstrap_password_hash`. A config that still has `admin_password_hash` fails to load with an error that names the new key. An install that has only the old file or old env var and no new hash refuses to start, with an error that says to rename it; before this check it would have started with a new random password.
- **An IAM backup whose users have no `id` is refused with `400`.** The message names release 2.2.3, which converts such a backup: restore it there, export a new backup, and restore that one. A backup `secrets.json` that only has the singleton `storage` secret no longer fills a named S3 backend.
- **A node before 2.0 must not run beside this release.** Since 2.0.0 a reference lock for a routed bucket uses the identity `backend\0real_bucket`; this release takes only that lock object, so a node that still uses the bare bucket name no longer excludes it. A lease body without `boot_id` reads as corrupt, and a lock or lease body without `ttl_secs` is judged by this node's TTL on the server clock; every 2.x node writes both fields. A coordination witness without the `If-Match` verdict (written by 2.0.0) makes the node probe once more.
- **ListObjectsV2 continuation tokens from before 2.0 are refused.** A token that is neither `dg1.` nor a sealed `dg2.` token answers `400 InvalidArgument`. The metric `deltaglider_list_legacy_continuation_tokens_total` is removed.
- **A node upgrades only from 2.2.x.** A config DB below schema v29 is refused at boot with `SchemaTooOld`: open it with release 2.2.3 first, then upgrade. A synced copy in the sync bucket that is older than 2.2 is not merged: the first node of this release replaces it with its own DB at the next upload (audit entry `config_sync_replace_old_copy`). A copy or base without a sync generation merges as a union with no deletes (the row-age rollback rule is removed). The job rows are no longer moved out of the config DB at boot (`adopt_from` is removed), and a new jobs DB is born with `adopted = 1`, so a rollback to 2.2.3 keeps it.
- **The page `how-to/upgrade-to-2-0` is removed** (its address redirects to the upgrade guide).

### Changed

- **The request slots stay held until the end of a long `CompleteMultipartUpload` answer.** A Complete that answers `200` at once and sends spaces holds its slot of the global limit (`DGP_MAX_CONCURRENT_REQUESTS`) and the share of its backend until the answer ends. Before, the slots went back when the headers went out.
- **A key below a `.dg` directory belongs to the proxy.** `.dg` is the proxy's own namespace. A key below a `.dg` directory at any depth, or a file named `.dg`, gets `400` on every request that names it (`GetObject`, `HeadObject`, `DeleteObject`, a copy source), as a write already did. No listing shows such a key, on an S3 backend or on a filesystem backend, with any delimiter. `DeleteBucket` removes such keys when the bucket holds no other key, where it answered `409` before. A migrate does not meet such a key. This removes the exception that release 2.2.1 added for keys that an older release stored there.
- **Only `.dg-tmp.*` is a temporary file name.** The start-up sweep no longer removes `.tmpXXXXXX` files, and a filesystem backend lists them as ordinary objects.

### Fixed

- **A write refused before its body is read no longer resets the connection behind a reverse proxy** (#187). For a request whose signature the proxy verified, the proxy now reads up to 64 MiB of the body (30 seconds at most) before it answers with the error; a request that declares a larger body is not read. The body is not read for an anonymous request, a presigned request, a request with `Expect: 100-continue` (the client then sends no body), a request that an IAM policy denies, or a request that an admission block refuses; the connection closes after the answer.

## v2.2.3 — 2026-11-18

### Fixed

- **A delta GET serves a deltaspace whose reference records no size** (#187). The Python `deltaglider` CLI wrote `reference.bin` without `dg-file-size`, and some copies carry `dg-file-size: "0"`. Since 2.2.0 the proxy read that as a limit of 0 bytes and answered every delta GET of the deltaspace with a permanent `503 SlowDown`. The proxy now reads such a reference up to the length of the stored object, and the reference's SHA-256 still checks the bytes.
- **The proxy never writes a reference with a wrong size.** Replication copied a reference's metadata as it read it, so a source reference with no `dg-file-size` reached the destination with `dg-file-size: "0"`, and the re-encrypt job kept that value too. Every reference write now records the length of the body that it writes. The usage counters of a replicated reference count its real size.
- **The metadata job also heals delta references** (#187). Jobs → New job → **Heal metadata…** (the `backfill-metadata` job, renamed in the UI) now has a second phase, `references`: it re-stamps every reference whose type marker, SHA-256 or size is missing, from its own bytes, under the lock of its folder. A reference whose bytes do not match the SHA-256 that it records is left as it is and listed as a failure. An upload into a folder whose reference records no size re-stamps it too. The S3 backend again reports a reference's recorded size as it is stored, so the job can see a missing size; reads and every reference write handle it.
- **A small disk is no longer always at level critical.** The critical level had a fixed floor of 1 GiB, so the free space of a disk smaller than 1 GiB was always below it, and every write to a filesystem backend on that disk got `503 SlowDown`. The floor now counts up to twice the critical percent of the disk (10% by default). From 10 GiB up nothing changes.
- **A refused client write is logged.** A write to a read-only bucket (encrypted on a backend without atomic writes, or marked `replication_target_only`) answered `403` but left no line in the proxy log. The proxy now logs a warning that names the bucket and the reason.
- **A reference that is longer than its recorded size answers `500`, not `503 SlowDown`.** The size and the body come from the same response, so a retry cannot help. The log names the object and says to fix its `dg-file-size` metadata.

## v2.2.2 — 2026-11-14

### Fixed

- **A stopped capability probe no longer leaves objects in a data bucket.** A probe that the process abandoned before its own cleanup (a stop during boot) left keys under `.deltaglider/_cwprobe/`; on a bucket that encrypts, the next boot then warned that the bucket holds objects that are not encrypted. Each capability probe, and the probe of the coordination bucket, now first lists the versions (with delete markers) and the open multipart uploads under that folder and removes those that are older than one hour on the clock of the backend (the `Date` of the listing; without it nothing is removed). It reads one page of each and never fails the probe. A capability probe gives the sweep a third of its 15 seconds; the probe of the coordination bucket gives it a fixed 5 seconds, and that probe has no overall deadline. A backend that cannot list versions (Cloudflare R2) gets a plain key listing instead, with the same rules. It removes only keys of the exact probe shape (a UUID with an optional `-mpu`). The boot sample of plaintext objects and the "refused plaintext" log line skip those keys.
- **A client write under `.deltaglider/_cwprobe/` is refused with `400`**, like the other reserved keys. A key that an older release stored there stays readable and deletable. The probe sweep removes only a key whose name is exactly a UUID with an optional `-mpu` and that is older than one hour, so an old client key of that exact shape is removed too. Every other key there stays.
- A migrate, a re-encrypt job and a backfill job skip a capability probe key that a stopped probe left in the bucket. Before, a migrate of such a bucket failed on that key, because the proxy refuses to store it.
- The "counter went negative" warning of the bucket usage counters now fires only for a row that a scan has ever set (a new `baselined` column; usage database schema 2). A row with no scan ever holds only the changes since counting began, so deleting an older object makes it negative by design. The schema step adds the column only when it is missing, runs in one transaction and never stamps a lower version, so an upgrade after a downgrade opens the database.
- `scripts/test-prod-config.sh` waits up to 20 seconds for the proxy to exit after SIGTERM before it sends SIGKILL.

## v2.2.1 — 2026-11-14

### Upgrade steps for the next release

- **The spool and upload limits follow the disk.** `DGP_SPOOL_MAX_BYTES` and `max_object_size` now default to `auto` (the spool was 16 GiB and `max_object_size` 100 MB). At start, after the sweep of the spool directory, the proxy sets the spool budget to 50% of the free space of its filesystem (25% when the spool shares a device with a filesystem backend or the data directory; at least 1 GiB; whole MiB). The largest multipart object and the total of open multipart uploads are each half of the budget, and `max_object_size` is the lowest of the per-upload limit, the multipart total and, with any S3 backend, 5 TiB (the largest S3 object). With 60 GiB free: spool 30 GiB, per upload 15 GiB, `max_object_size` 15 GiB; an object above a third of the budget (10 GiB here, the delta ceiling) is stored whole, not as a delta. A deployment with an explicit spool and the default `max_object_size` gets `max_object_size` = the derived limit (Helm default chart: 100 MiB to 768 MiB); set `max_object_size: 104857600` to keep 100 MiB. On a tmpfs or under Kubernetes with no value, the proxy uses 1 GiB and warns; the Helm chart and the operator set the value. To keep the old limits, set `DGP_SPOOL_MAX_BYTES=17179869184` and `max_object_size: 104857600`. See [the upgrade notes](docs/product/how-to/upgrade.md#the-spool-and-upload-limits-follow-the-disk-221).
- **New uploads are refused when the disk is nearly full.** At level high or critical on the spool disk, a request whose body, ciphertext or reference is larger than `DGP_SPOOL_THRESHOLD_BYTES` and that holds no spool yet gets `503 SlowDown`. At level critical on a filesystem backend disk, the writes that store bytes into its buckets get `503 SlowDown` (S3 write verbs, bulk copy and move, replication copies, lifecycle transitions, re-encrypt rewrites, migration copies); reads, deletes and delete jobs still work, a replication rule that replicates deletes keeps running (only its copies wait), and a migration or re-encrypt that waits for the disk lets deletes into its bucket pass (a migration waits for the disk of its target backend, not for the spool disk as a whole). A replication rule that deferred a copy for a full disk runs again at its own interval, at the earliest after 5 minutes. Each level has a ceiling in bytes (`DGP_DISK_*_MAX_BYTES`: 50, 25 and 10 GiB; `0` turns a level off). Add the alert rules of the monitoring guide, and set `DGP_SPOOL_MAX_BYTES` yourself on a Kubernetes `emptyDir` with a `sizeLimit` (the free space there is the host's, so the proxy also judges the spool by its use of that budget). See [the upgrade notes](docs/product/how-to/upgrade.md#new-uploads-are-refused-when-the-disk-is-nearly-full-221).

- **A coordination bucket that the backend refuses stops the boot.** An S3 error that no retry changes (a missing bucket, an unknown access key, a wrong signature, no right to write) ends the boot with exit code 1 and a message that names the bucket and `config_sync_bucket`. For a missing bucket, an unknown key and `AccessDenied` the boot first tries every 5 seconds for 30 seconds. No answer, a `5xx`, throttling, and a `3xx` or `4xx` without an S3 error body still let the proxy start, and a running proxy never exits on a later refusal. `/_/ready` shows `coordination: "unproven"` as information; the node stays ready.
- **IAM users wait for the first good sync.** With a `config_sync_bucket`, a request that is judged against the IAM database (an IAM key pair, `login-as`, browser connect, OAuth sign-in, the admin session of an IAM user) answers `503` until one sync ends well, or until `DGP_IAM_SERVE_UNCONFIRMED=true` is set. Public prefixes, preflight requests and the `HEAD /` probe are served. `/_/ready` answers `503` with `iam_sync: "unconfirmed"` only while the node refuses IAM users. A sync client that cannot be built (a config error, such as a filesystem backend with a `config_sync_bucket`) leaves the sync off, as before, and the local IAM database is served. A pull that the store answers but this release cannot use (a copy from a newer release after a downgrade, or one refused as a rollback) confirms the local database and logs an error.
- **A change of the admin password hash ends the other admin sessions.** This includes a backup restore; the session that restores stays.
- **A backend host that resolves only to refused addresses stops the start and refuses an apply**, with a message that names the backend and `allow_local`, also for a backend that no bucket uses.
- **`DGP_OUTBOUND_USE_SYSTEM_PROXY=true`** sends webhook, Slack and OIDC requests through the system proxy (`NO_PROXY` applies). The default (direct) is unchanged. With the proxy, the address check of the target cannot run.
- **The spool directory is made with mode `0700`** also when the proxy makes it again after a removal.
- **A deploy must stop the old process before it starts the new one.** A second process on one state directory exits after `DGP_STATE_LOCK_WAIT_SECS`. Its error now names the holder process and the fix. A rolling update on a shared volume works while the overlap stays shorter than `DGP_STATE_LOCK_WAIT_SECS`. Kubernetes with a shared PVC needs `strategy: Recreate`. The Helm chart already uses `Recreate`; the operator gives every pod its own volume.
- **`--set-bootstrap-password` refuses while a server runs when it must re-encrypt the config DB.** Stop the server first.
- **Set the readiness probe `timeoutSeconds` to 5 or more.** `/_/ready` runs its checks at the same time and answers within 3 seconds. The Helm chart and the operator now set 5. The live backend probe runs to its end in the background, and `/_/ready` answers from its last verdict while it runs.

- **A stop now waits for detached work, so it can take up to 55 seconds.** A `DeleteObjects` batch and the store of a `CompleteMultipartUpload` run on after their request ends. A stop now waits for them up to 15 seconds (after the 10 seconds for requests) and logs how many tasks it cut. Keep `terminationGracePeriodSeconds` and `stop_grace_period` at 60 seconds or more.

### Added

- **Disk watermarks.** A monitor measures the free space of the spool directory, of the root of every filesystem backend and of the data directory every `DGP_DISK_MONITOR_INTERVAL_SECS` (30 s); each measure has a deadline (`DGP_DISK_MEASURE_TIMEOUT_SECS`, 5 s), and a role whose measure fails keeps its last level. Each disk has a level: ok, low (below 15% free, `DGP_DISK_LOW_PERCENT`), high (10%, `DGP_DISK_HIGH_PERCENT`) or critical (5% or 1 GiB, `DGP_DISK_CRITICAL_PERCENT`). Low and high also have a floor from the spool limits, and every level has a ceiling in bytes (`DGP_DISK_LOW_MAX_BYTES`, `DGP_DISK_HIGH_MAX_BYTES`, `DGP_DISK_CRITICAL_MAX_BYTES`; `0` turns the level off). A level rises at once and falls one step at a time, when the free space is `DGP_DISK_RECOVER_POINTS` (2) percentage points above its entry threshold (at most a fifth of its ceiling). The proxy logs a level change, with advice that follows the role, and repeats a high or critical level every 10 minutes. A setting that is not taken as written (a size with a unit, a percent out of range, a ceiling below a higher level's) is a named warning of `config lint` and of the start.
- Where the free space is not the real limit (Kubernetes, a tmpfs, a disk that cannot be measured), the proxy also judges the spool by the share of `DGP_SPOOL_MAX_BYTES` that running requests have reserved, live at every new request (the role `spool-budget` shows it in the gauge). At start it compares the free space of the spool directory with the budget and warns when the free space is smaller; an explicit budget on a hidden limit does not warn.
- New gauges: `deltaglider_spool_budget_bytes`, `deltaglider_spool_used_bytes`, `deltaglider_spool_dir_free_bytes`, `deltaglider_spool_dir_total_bytes`, and `deltaglider_disk_free_bytes`, `deltaglider_disk_total_bytes` for each `path_role` (`backend:<name>`, `data`), and `deltaglider_disk_level` for each role (`spool`, `spool-budget`, `backend:<name>`, `data`). The monitoring guide has Prometheus alert rules for them.
- **A key below a `.dg` directory is listed again.** An object that an older release stored there is a key like any other: a listing shows it (the proxy's own files, the listing facts and the delta baselines, stay hidden), a client reads and deletes it, `DeleteBucket` names it in its `409`, and a migrate stops before the flip with a failure that names it, because the new place refuses to write a `.dg` key. Delete such a key or copy it to another name before a migrate. A write to a `.dg` key still gets `400`.
- **`CopyObject` judges `If-Match` and `If-None-Match` of the destination**, on every write path of the copy. `If-None-Match: *` on an existing destination and an `If-Match` with another ETag (or a weak one) now get `412 PreconditionFailed`, and `If-Match` on a missing destination gets `404`.
- **A delete job stops with a clear message when its user cannot be found by id.** A backup restore and an IAM sync merge can give a user a new id; start the job again as that user.
- **`upgrade.md` lists every new reason for a boot to fail** of 2.2.0 and 2.2.1 with its fix, the `400` for a `.dg` key and the 255-byte name rule.

- **An object above 5 GiB is stored with a backend multipart upload.** An S3 backend takes at most 5 GiB in one PutObject request (AWS S3 and Ceph RGW alike). A client multipart object, a delta or reference above that size, and the ciphertext file of a proxy-encrypted bucket now go to the backend with CreateMultipartUpload, UploadPart (parts of 64 MiB, four at a time, each streamed from the spool files) and CompleteMultipartUpload. The proxy aborts the backend upload on every error. The client's multipart ETag and all metadata are unchanged. A part has no deadline for the whole operation, and an attempt and its read timeout may last one hour; the stalled-stream protection (`DGP_S3_STALL_GRACE_SECS`) ends a part whose body does not move (a wait for the answer after the last byte is no stall). The CompleteMultipartUpload waits `DGP_S3_COMPLETE_TIMEOUT_SECS` (900 s) for its answer in one attempt, and the SDK sends at most 3 attempts, so a hung backend holds the object lock, the detached slot and the spool for at most 45 minutes. When a Complete fails but its object is at the key (a lost answer, a retry that gets `NoSuchUpload`), the proxy finds the object by its ETag (the MD5 of the part MD5s) and its metadata (`dg-created-at`: the time of this write), and reports the success; the parts are not sent again, and an older object with the same bytes is not taken for this write. A write with a condition (`If-None-Match`, `If-Match`: a delta baseline with the cross-instance reference lock, a rewrite of a stored version by the re-encrypt job) uses a multipart upload only on a backend whose probe proved that CompleteMultipartUpload enforces the condition (the capability probe now tests it: three tiny uploads, at start and at "Check again"; `GET /backends` shows `conditional_complete`, and the start-up log says it). A refused condition is a lost fence, never an overwrite. Without the proof (not probed, unknown, or not enforced) nothing is sent: a first delta baseline above 5 GiB is stored whole (`dg-passthrough-reason: delta-unavailable`), and the re-encrypt job treats the rewrite as one on a backend with no conditional writes: a job that holds the write gate writes the object without the condition, and a job that does not fails the object with a message that names the backend and the gap. So the largest object is `max_object_size`, up to 5 TiB (the auto limit no longer stops at 5 GiB with an S3 backend), and the boot warning about the 5 GiB limit is gone; the config check warns above 5 TiB.
- **A `CompleteMultipartUpload` that runs longer than 5 seconds answers `200` at once and sends a space every 100 ms until the store ends**, then the result document, as AWS does. A client with a read timeout (the AWS CLI waits 60 s) no longer gives up on a store of many GiB. A failure after the `200` is an error document in the `200` body, which the AWS SDKs and the AWS CLI read as the error. A `Complete` that is slower than 5 seconds carries no `x-amz-storage-type` or other storage fact headers, because the headers are sent first. A retry that joins a store that is still running gets the same keepalive.
- **An `EntityTooLarge` answer of the backend is `400 EntityTooLarge`** on every path (PutObject, Complete, copy, form POST), where it was a `500`. A request that joins a `Complete` whose store failed now gets the real failure of that store, not the retryable `503 SlowDown` "ended before it finished" (that answer stays for a store that did not run to its end).

### Fixed

- **A listing on an S3 backend never shows the stored (compressed) size of a delta.** A delta that an older release stored has no listing facts. The first listing that met it showed its stored size and healed it in the background. This holds for a plain bucket on a backend that also holds a key for an encrypted bucket: the proxy trusted no listing facts on such a backend, so every old delta of the plain bucket listed its stored size for good. A bucket that no key can have sealed (it writes plaintext, has no key or legacy key of its own, and its backend has none) now reads its listing facts. A bucket that encrypts, that stopped encrypting and still has a legacy key, or that has `encryption: {mode: none}` on a backend that has a key, ignores them. A `!!2` listing token always wins over a `!!1` entry. A client listing (an S3 `ListObjects` or `ListObjectsV2` request) now sends one `HEAD` request for each such delta (at most 10 at the same time, at most 15 seconds for each page, one `HEAD` for a delta that several listings miss at the same time), shows the original size and ETag, and writes the facts for every later listing. A `HEAD` that the backend refuses or does not answer in time leaves the stored size in that one listing, and the background healer repairs the entry. The `backfill-metadata` job also writes the missing listing facts of the deltas in a bucket, so one run repairs a whole bucket. See [the upgrade notes](docs/product/how-to/upgrade.md#a-listing-shows-the-original-size-of-every-delta-221).
- A backend upload no longer ends at the read timeout of the client. `DGP_S3_READ_TIMEOUT_SECS` (60 s) is a deadline for the whole request, from the first byte of the body to the response headers, so a PutObject or an UploadPart whose body needed more than 60 s to leave (a part of 64 MiB over a link below 1 MiB/s for that connection) never got an answer, and each retry sent the body again from its start. An upload now carries its own attempt and read timeout (its deadline, or one hour when it has none); the stalled-stream protection ends a body that does not move. A server-side copy has the same problem, because the backend answers only when it has copied the object: CopyObject, UploadPartCopy, the metadata rewrite of an object (a self-copy) and every CompleteMultipartUpload now carry their own timeouts too (the deadline of an upload of the same size, or one hour for a Complete). A source test (`size_dependent_requests_carry_their_own_timeouts`) fails when a new size-dependent request on the upload client has none.
- A first write to a bucket with a quota, during the first scan of that bucket, can no longer count twice. The scan that the quota check starts could list the object between its storage write and the record of its size, and the proxy then kept that count as the trusted size of the bucket and added the write on top of it; the bucket stayed over its quota, also after a delete, until an operator ran a Refresh. A scan now becomes the trusted size only when no write sat between its storage write and its accounting when the scan ended (a write counts while it holds the lock of its object or deltaspace; a client upload that still receives its body holds none, and a copy holds the lock of its destination while it reads its source). The scan that a write starts publishes its snapshot at once and is then repeated, at most twice, after the writes ended, so a bucket with one writer after the other still gets a trusted size; each repeat is a full listing. The usage Refresh follows the same rule. A write that began after the listing can no longer lose its change when the scan ends.
- A listing with a delimiter no longer shows a common prefix that holds only the proxy's own files (the listing facts and the delta baselines), also with a delimiter other than `/` or with several characters. An S3 backend shows a prefix without a listed key in three cases: a folder that holds only a baseline (the filesystem backend hides it), a prefix that it cannot check (the page already checked 8 prefixes, the check needs more than 6 requests, or the backend refuses the prefix as a name, as MinIO does for `prefix=.`), and a delimiter that occurs inside the `.delta` suffix of a stored name (an older limit; see the compatibility page). Any other error of a check (a `503 SlowDown`, a timeout, an authorization error) fails the LIST with that error, and the proxy's own `.dg/` is never shown. The checks of a page run one after the other: at most 8 prefixes of at most 6 requests. The root `.dg/` of the listing facts costs 2 requests, and none for the next 60 seconds (only a prefix below `.dg`, where no client write adds a key, is remembered). The filesystem backend never repeats the common prefix of the continuation token on the next page.
- A listing-facts write that the full queue refused is offered again by the next listing of its object, so the size of a delta in a listing is right on every node without a healer request. The registry of refused writes forgets an object that was deleted or written again, and counts an entry that it must drop for room (`deltaglider_listing_facts_queue_dropped_total{queue="unwritten"}`).
- The owner of a delete job can cancel it after the keys of that user were rotated, and the job goes on to act as the user.
- A spool check that panicked kept `/_/ready` at `503` for ever. A panic now gives one failed verdict, and the next round replaces it.
- A migrate job stops when its durable progress save fails, before the flip and before the source delete. The flip and the cleanup take a proof that only a successful durable save makes.
- A failed write inside a page of the event-driven replication consumer now rolls the whole page back and returns the error.
- The start-up sweep keeps a file named `.tmpXXXXXX` that carries proxy metadata (an object that a release before 2.0 stored under that key).
- The S3 `503` of a node whose config DB no key opens, and the Kubernetes guides, now name `kubectl port-forward` as the way to the recovery wizard.

### Changed

- At disk level high or critical on the spool disk, a new request that needs a spool file for a body, a ciphertext or a reference above the spool threshold gets `503 SlowDown` (the message names the level, the directory and the setting to change); a running request, a read, a delete and a small upload are not affected. At level critical on the disk of a filesystem backend, a write that stores bytes into a bucket of that backend gets `503 SlowDown`, and replication copies, lifecycle transitions, re-encrypt rewrites and migration copies wait; deletes, delete jobs, mirror deletes (event-driven and in a walk), lifecycle expiry and the metadata backfill never ask the disk. A multipart upload is refused at its start and at each part. A small body against a reference above the spool threshold is stored whole (`delta-unavailable`) while the spool disk is full, as when the budget is full. A replication walk defers one copy that needs space and goes on, so the deletes of other directories run; the cursor stays before the deferred copy. A copy event that a full disk refuses is skipped (the rule is made due for a walk after 5 minutes, which repairs it), so it never holds later events. A cancel or kill of a job that waits for the disk runs at its next claim, and the file browser's bulk delete and move source delete pass while a job waits. `/_/ready` does not change.
- The bundled SQLCipher is 4.20.0 (SQLite 3.54.1; `rusqlite` 0.42), which carries the fix for CVE-2026-119375 in the C SQLite library. The database format is unchanged: a config or jobs database that an older release wrote opens as before.
- The `quinn-udp` dependency is 0.5.16, which carries the fix for RUSTSEC-2026-0538 (a receive loop that can spin after a truncated datagram).
- `DGP_SPOOL_MAX_BYTES` accepts `auto` (new default), a percent such as `40%`, or bytes; `max_object_size` accepts `auto` (new default) or bytes. One pure function (`derive_limits`) sets the limits from the disk, once at start and again at each config apply; a limit never changes while an upload runs. An explicit value always wins. The proxy warns (never fails) when an explicit spool budget is above 90% of the free space, or above the free space on a device shared with backend data, and when an explicit `max_object_size` is above the lowest of the per-upload limit and the multipart total. A config apply that puts a filesystem backend on the spool's device logs that the 25% share applies at the next start. A `DGP_SPOOL_MAX_BYTES` that does not parse is logged and read as `auto`. `limits` and the boot line show the delta ceilings: a third of the spool budget, and a quarter for a proxy-encrypted bucket and for a multipart upload. An explicit per-upload limit or multipart total above the whole spool budget warns, and an auto `max_object_size` never exceeds the budget or, with a proxy-encrypted bucket on S3, the largest object whose ciphertext fits one 5 GiB PUT. A form POST over the size limit now answers HTTP 400 `EntityTooLarge`, as every other path does. `GET /_/api/admin/config` has a new field `limits` with each effective value, its source (`auto`, `explicit`, `env`) and the disk facts; the start-up log has one `[limits]` line; the `400 EntityTooLarge` messages that name `DGP_SPOOL_MAX_BYTES` or `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` say whether the limit was derived.
- A filesystem LIST holds at most `65,536 + depth x 1,024` directory entries for one request: the levels of a nested tree share one budget.
- A lifecycle run takes one write admission for each object it copies, and one for the delete batch of a page. A maintenance job that arms in the middle of a page waits for one object copy at most, and the run defers at the next object. A move-mode run that resumes after such a deferral finds the objects that it already copied, sends no second transition event for them, and deletes their sources.
- A multipart upload that the proxy opens on a backend for its own writes (a streaming copy, an UploadPartCopy copy above 5 GiB) is aborted when the copy is cut, for example by the 30-minute limit of one object copy or by a killed run, also during the Complete request. One guard type covers every such upload and stays armed until Complete returns `Ok`. A failed abort is logged.
- A `DeleteObjects` batch or a `CompleteMultipartUpload` store that runs after its request counts its spool space against the same backend share as its request (`DGP_BACKEND_SHARE_PERCENT`).
- A retried `CompleteMultipartUpload` that joins a running Complete gets the owner's answer when the answer depends only on the upload and its parts (`InvalidPart`, `EntityTooSmall`, `EntityTooLarge`, ...). When the owner was refused for a reason that depends on its own request (a precondition, a quota, an access refusal) or its request ended first, the retry gets `503 SlowDown` and becomes the owner on its next attempt.
- A retry of a `CompleteMultipartUpload` that already succeeded (the answer was lost) with `If-None-Match: *` or `If-Match` gets the success with the same ETag, while the key still holds the object that this upload wrote. When another client replaced or deleted the key meanwhile, the preconditions of the retry are judged against what the key holds now (`412` for `If-None-Match: *` on an existing key).
- An upload whose Complete store panics before the object is written goes back to open at once, not after `DGP_MULTIPART_COMPLETING_TIMEOUT_SECS`. After the object is written, the upload counts as completed and a retry gets the success.
- A write request counts as in flight for a maintenance drain only when its signature is verified and the gate admitted it. A request that is refused does not stay in flight, and one that has not finished its verification is not in flight. A write request that has no count slot is refused with `503`. A drain that times out samples the counts three times before it fails a job.

## v2.2.0 — 2026-11-11

### Upgrade steps for the next release

- **Send a length with every upload body.** A `PutObject` that declares no body length (neither `Content-Length` nor, for an aws-chunked body, `x-amz-decoded-content-length`), such as a body sent with plain `Transfer-Encoding: chunked`, now gets `411 MissingContentLength`, as on S3. The proxy needs the length to reserve memory or spool space for the body before it reads it. AWS SDKs and the usual S3 tools always send it.
- **Size `DGP_SPOOL_MAX_BYTES` and `DGP_SPOOL_DIR` for concurrent large uploads.** A `PutObject` body larger than `DGP_SPOOL_THRESHOLD_BYTES` (16 MiB by default) is now read into a spool file instead of into memory, so concurrent large uploads use disk: about the size of each upload, and twice that for a bucket that the proxy encrypts. Put `DGP_SPOOL_DIR` on a real disk of that size, not on a tmpfs or a Kubernetes `emptyDir` without a size limit. An upload whose declared size is larger than `DGP_SPOOL_MAX_BYTES` now gets `413 EntityTooLarge` before its body is read, with a message that names `DGP_SPOOL_MAX_BYTES`. In a bucket that the proxy encrypts, the body and its encrypted copy must fit together, so the largest upload there is about half of `DGP_SPOOL_MAX_BYTES`; the message names the encryption. A copy of a large delta object holds its source's spool file while it writes the destination, so it needs about twice its size in spool space and gets `413 EntityTooLarge` at once when that does not fit.
- **A multipart object can be at most `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES`.** Every multipart part now goes from the request straight into a relay file in the spool, also for an upload that can become a delta (it used to stay in memory up to `DGP_SPOOL_THRESHOLD_BYTES`). One upload can hold at most `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` of spool space (default half of `DGP_SPOOL_MAX_BYTES`, so 8 GiB with the default 16 GiB spool), so a larger multipart object gets `413 EntityTooLarge`, with a message that names the variable. Raise `DGP_SPOOL_MAX_BYTES`, or set `DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES`, if you upload larger objects. The default of `DGP_MAX_TOTAL_MULTIPART_BYTES`, the spool space that all open uploads may hold together, is now half of `DGP_SPOOL_MAX_BYTES` instead of `max_object_size × DGP_MAX_MULTIPART_UPLOADS / 4`. With the default spool of 16 GiB, the total multipart capacity of a proxy therefore drops to 8 GiB (it was 2.5 TB with a `max_object_size` of 10 GiB). Two concurrent uploads of 5 GiB each can then get `503 SlowDown` on their later parts. An upload that a client abandons holds its share until the idle sweep removes it, which can take up to 1 hour. Both caps count the spool space that a part reserves, whole MiB and at least 1 MiB for each part, and a part counts from its admission, before its body arrives. Size the spool disk for the multipart uploads that are open at the same time, and twice the size of an upload that completes as a delta, or set `DGP_MAX_TOTAL_MULTIPART_BYTES`.
- **Kubernetes: the spool budget follows the size of `/tmp`.** The Helm chart now sets `DGP_SPOOL_MAX_BYTES` to three quarters of `tmp.sizeLimit` (1.5 GiB with the default `2Gi`), because the spool lives in `/tmp` and a pod whose `emptyDir` grows past its limit is evicted. `tmp.sizeLimit` must now be given in `Mi` or `Gi`. The operator gives `/tmp` a size limit of 8 GiB (it had none) and sets `DGP_SPOOL_MAX_BYTES` to 6 GiB. Raise `tmp.sizeLimit` in the chart for larger or more concurrent uploads.
- **The spool directory must be private to the proxy's user.** The proxy creates `DGP_SPOOL_DIR` with mode `0700`. An existing directory that only its group can write to (made under umask `002`) is set to `0700` at startup. A directory that another user owns, or that all users can write to (such as `/tmp` itself), now stops the proxy at startup with an error that names it. Give `DGP_SPOOL_DIR` a directory of its own.
- **A multipart part can be at most 5 GiB.** An `UploadPart` or `UploadPartCopy` part larger than 5 GiB (S3's limit) or than `max_object_size` now gets `413 EntityTooLarge` from its declared length, before the proxy reads it.
- **Put every field of a browser form upload before the file.** The proxy now reads a form upload (`POST /{bucket}` with `multipart/form-data`) as a stream and ignores the fields after the file, as S3 does. Before, it read the whole form first and used the fields after the file too. A form that sends `key`, `policy`, `x-amz-signature` or `x-amz-meta-*` after the file now fails or stores without them; the AWS SDKs and the embedded browser put the file last. A form must also declare its length in `Content-Length` (else `411 MissingContentLength`), and a field other than the file can be at most 64 KiB (1 MiB for all of them together, with their names), else `400 InvalidArgument`. A form can have at most 1,000 fields on each side of the file, and the proxy reads at most 5 MiB of form bytes (fields, names, part headers) on each side of the file.
- **The 300-second request timeout includes the wait for spool space.** A large upload that finds the spool budget full waits for space (up to `DGP_SPOOL_ACQUIRE_TIMEOUT_SECS`) before the proxy reads its body, and that wait counts toward the timeout of the request.
- **Run one process per state directory.** The proxy now takes a lock on the folder of `deltaglider_config.db`. A second process on the same folder waits up to `DGP_STATE_LOCK_WAIT_SECS` (default 60) and then exits with a message that names the folder. On Kubernetes, set `updateStrategy.type: Recreate` for a deployment with one shared volume (the Helm chart now does), because a rolling update starts the new pod while the old one still runs. Give each replica its own volume.
- **Two more boots now fail.** A second process on a locked state directory exits after the wait. A proxy with no terminal and a bootstrap password hash that it cannot write to `.deltaglider_bootstrap_hash` exits, because the admin password would be lost at the next start. Make the folder writable, or set `DGP_BOOTSTRAP_PASSWORD_HASH`.
- **Check `/_/ready` after the upgrade.** It answers `503` when no key opens the config DB (`config_db: "key_mismatch"`), and it has a `spool` field (`ready` or `unusable`). A node with `503` gets no traffic from a Kubernetes Service. Reach the recovery wizard through `kubectl port-forward pod/<name> 9000:9000`.
- **A coordination bucket with an unknown verdict.** When the boot probe cannot reach the coordination bucket, the proxy still starts, but the lease, the reference lock, the encryption witness and the config sync upload do not write until a background probe proves the bucket. A delta PUT answers `503 ServiceUnavailable` (the reference lock), and a write to a witnessed bucket answers `503 SlowDown`. When a probe proves the bucket, the writers open without a restart: the lock and the lease at once, the encryption witness at its next poll (up to 30 seconds), and the parked config database upload at the next sync poll (up to 5 minutes). After two probes in a row that prove no atomic conditional writes, the proxy stops with exit code 1 after a graceful drain.
- **Set `terminationGracePeriodSeconds` to at least 60** (the Helm chart does). A stop takes up to 40 seconds: 10 for requests, 10 for a maintenance job, 10 for the event outbox and `DGP_SHUTDOWN_TIMEOUT_SECS` (default 10) for blocking work.
- **`event_delivery.batch_size` has a new meaning.** Before, it was the most events that one tick claimed. Now a tick claims batches of `batch_size` rows one after the other, for as long as the last batch was full and more than half of its rows were delivered, and for up to one `tick_interval`. Raw webhooks get up to 8 posts at the same time. An operator who set a small `batch_size` with a long `tick_interval` to protect a slow receiver now gets continuous traffic. Set a lower `batch_size` and put a rate limit in front of the receiver if it cannot take this load.
- **Outbound webhook, Slack and OIDC requests no longer use `HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY` from the environment.** With a proxy, the proxy resolved the target name, so the connect-time address check never ran. These requests now connect directly. A deployment that reaches a webhook, Slack or an identity provider only through an egress proxy must allow a direct route to those hosts, or put the filtering on the network.
- **An `https` S3 endpoint whose name resolves to loopback now needs `allow_local: true`.** A TLS sidecar or tunnel that you reach through `/etc/hosts` or `hostAliases` still lets the proxy boot, but every backend request fails with "SSRF guard: … resolved only to refused address(es)" until you set `allow_local: true` on that backend.
- **The jobs database has `-wal` and `-shm` files.** `deltaglider_jobs.db` now runs in write-ahead-log mode, so next to it the proxy keeps `deltaglider_jobs.db-wal` and `deltaglider_jobs.db-shm`. A backup of `deltaglider_jobs.db` alone can miss the newest commits, and a file copy while the proxy runs can be wrong. Back up the three files with the proxy stopped, or take a snapshot of the whole volume at one instant. The proxy user must be able to create these two files in the folder of the database. The Full Backup does not hold this database. The files `deltaglider_jobs.db-wal` and `deltaglider_jobs.db-shm` are in `.gitignore`.
- **A power loss can lose the last job commits.** The jobs database commits without waiting for the disk, except the commits that an effect which cannot be undone depends on: the claim of an outbox batch, the Slack post record, each migrate phase save and the first copy of job rows from an older release. A lost append to the outbox is a lost event, and a lost settle is a re-delivery.
- **Remove a `0` from `advanced.blocking_threads`, `advanced.codec_concurrency` and `advanced.filtered_list_max_engine_pages`** (and from `DGP_BLOCKING_THREADS`, `DGP_CODEC_CONCURRENCY`, `DGP_FILTERED_LIST_MAX_ENGINE_PAGES`). A `0` in one of these now stops the proxy at startup with an error that names the setting. Before, it caused a panic at startup or a hang. Other `DGP_*` timeouts and counts that a `0` would break (for example `DGP_REQUEST_TIMEOUT_SECS`, `DGP_MAX_CONCURRENT_REQUESTS`, `DGP_CLOCK_SKEW_SECONDS`, `DGP_SESSION_TTL_HOURS`) are read as `1`.

### Security

- `PUT /_/api/admin/password` now shares the sign-in lockout of the login endpoint, records each wrong guess in the audit log as `change_password_failed` (never the password), and ends the other bootstrap sessions when the password changes. The session that changed the password stays.
- A bulk-delete job is cancelled by the principal that started it (the IAM access key id), not by a display name. A user named `admin` can no longer cancel the jobs of the admin session.
- A filtered LIST, with any delimiter (`/` too), no longer shows a folded name (a folder such as `certs/`, or `sec` for `secret/k`) when a Deny statement may hide keys under it and no visible key lies under it. Each such name costs at least one more backend LIST. When the scan budget cannot finish the check of a name, the page stops before it (it can be empty) and its sealed continuation token holds the progress of the check. The next page goes on from there, and always reads at least one more page of keys, so a client that follows the tokens lists every allowed folder, whatever `advanced.filtered_list_max_engine_pages` is (a budget of 1 works, with more pages). The set of entries that a LIST returns no longer depends on the hidden keys that lie after a `start-after` value. The page boundaries still can: a client that sends many `start-after` values can find where a large hidden folder lies, and a lower `advanced.filtered_list_max_engine_pages` makes this possible with fewer hidden keys. A delimiter of more than one character now lists the whole request instead of a visible prefix, so the folding is the same as without the filter.
- The sealed continuation token of a filtered LIST page that holds the progress of such a check starts with `dg2.`, like every sealed token, and is told apart inside its authenticated data. An older release (2.1.0 or earlier) answers `400 InvalidArgument` for it and does not read it as a key, so a rolling upgrade, a downgrade or mixed versions behind a load balancer never give a wrong listing: the client starts the listing again. A token with progress always has the same length (about 4.2 KB), so its length does not show the length of a hidden name.
- The presigned `X-Amz-Signature`, `X-Amz-Credential` and `X-Amz-Security-Token` no longer reach the logs. The request span shows them as `REDACTED`, and `s3s::service` and `s3s::ops` stay at `info` whatever the log level, because the first logs the whole request at `debug` and the second logs the expected signature of a request whose check fails.
- An S3 backend endpoint name that resolves to a loopback address (for example `localtest.me`) is refused at connect time, as the literal `127.0.0.1` already was. `allow_local: true` permits loopback only. Link-local addresses (169.254.0.0/16, fe80::/10) and the cloud metadata and credential endpoints (169.254.169.254, 169.254.170.2, 169.254.170.23, fd00:ec2::254, fd00:ec2::23, and their IPv4-mapped and NAT64 forms) are refused in every policy, `allow_local` included. Private (RFC 1918) answers stay allowed for on-premises storage behind internal DNS.
- A webhook or OIDC HTTP client that cannot be built is an error. Before, the proxy fell back to a default client without the SSRF resolver. Every such client now comes from one builder (the SSRF resolver, no redirects, no environment proxy), and a source guard refuses any other.
- Where the session cookie is `Secure` (TLS at the proxy or behind a trusted `X-Forwarded-Proto: https`), its name is `__Host-dgp_session`. On plain HTTP the name stays `dgp_session`. On a `Secure` request the proxy reads only the `__Host-` name, so a plain-named cookie from a sibling origin or subdomain is no session. Sessions live in memory, so every session from before the upgrade ends at the restart anyway. Logout clears both names.

### Added

- `DGP_STATE_LOCK_WAIT_SECS` (default 60): how long a starting process waits for the state directory lock. `0` means do not wait.
- `DGP_SHUTDOWN_TIMEOUT_SECS` (default 10): how long the exit waits for work on the blocking threads.

### Added — A passthrough object says why it was stored whole

- `HeadObject` and `GetObject` now return `x-amz-meta-dg-passthrough-reason` on an object that the proxy stored whole: `not-delta-eligible`, `compression-disabled`, `no-delta-requested`, `over-max-object-size`, `delta-name-too-long`, `multipart-over-delta-cap`, `delta-ratio-over-limit` or `delta-unavailable`. Before, `x-amz-meta-dg-note: passthrough` did not say whether a file type, a size limit or a poor delta caused it. The header follows the rule of the other delta facts: a reader that may not read the whole folder of the key does not get it. An encrypted bucket does not keep it. On an S3 backend the header is left out when the object's metadata would be larger than S3's 2 KB limit with it, so it never makes a write or a copy fail. See [Why an object is stored whole](docs/product/reference/s3-api-compatibility.md#why-an-object-is-stored-whole).

### Changed — Multipart parts are relay files, and a large upload still becomes a delta

- A multipart upload of a delta-eligible type used to keep every part in memory until the upload held more than `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES` (64 MiB), and every `UploadPart` body was read whole into memory before the proxy kept it. The proxy now writes every part from the request straight into a relay file in the spool, whatever the type and the size of the upload, so no part is held in memory. The part's `Content-MD5`, checksum and payload hash are checked while it arrives, as for `PutObject`. When the upload completes, the proxy joins the relay files of a delta candidate into one spool file and delta-encodes that file as a stream. `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES` now decides only whether the proxy tries a delta, so raising it no longer raises memory use. The spool use of such an upload peaks at twice its size for a short time; when the spool cannot hold the joined file, the object is stored whole with `x-amz-meta-dg-passthrough-reason: delta-unavailable`.
- A part for an upload that does not exist, that is being completed, or that a cap would refuse is now refused before the proxy reads its body. `UploadPartCopy` reads its source into the part's relay file as a stream.
- The proxy checks each relay file against the MD5 and the size that its part arrived with before it stores the upload. This check is a read of its own, separate from the read that uploads the files, so a relay file replaced between the two reads would be stored. Only the proxy's own user can replace a relay file, because the spool directory is private to that user (see the upgrade step).

### Fixed — A browser form upload is checked before its file is read

- The proxy read the whole body of a browser form upload (`POST /{bucket}` with `multipart/form-data`) into memory, up to `max_object_size`, before it checked the policy signature. So a request without valid credentials could make the proxy allocate up to `max_object_size` of RAM. The proxy now reads the fields before the file, checks the signature, the policy and the permission of the user, and only then reads the file. It reads the file as a stream, like a `PutObject` body: into memory up to `DGP_SPOOL_THRESHOLD_BYTES`, or else into a spool file, capped by the maximum of the policy's `content-length-range`. Before the signature check, the proxy reads at most 5 MiB of the form and at most 1,000 fields, counted on the request body, so a part header that never ends or a flood of empty fields cannot make it hold more. A form for a bucket over its quota is refused before its file is read. See [How the proxy reads an upload body](docs/product/reference/s3-api-compatibility.md#how-the-proxy-reads-an-upload-body).
- An `UploadPart` body no longer computes a SHA-256 of the part when no signed payload hash needs it. The part's MD5 (its ETag) and the checksums that the request announces are computed as before.

### Fixed — Large stored bodies no longer pass through memory in the storage layer

- On an S3 backend without proxy encryption, a multipart upload that the proxy stores from its relay parts was assembled in memory before the PUT, so its memory use was the size of the object. The proxy now sends the part files as one PUT body of a known length, read from the files. A retry of that PUT reads the files again from their start.
- In a bucket with proxy encryption, a delta or a `reference.bin` was read whole into memory and then decrypted whole, and a baseline written from a spool file was read whole and encrypted in memory. The proxy now decrypts these bodies frame by frame as they are read, and it encrypts a file body into a spool file that holds spool budget. The memory use is one frame (64 KiB), whatever the size of the object.
- A delta that a large PUT (above `DGP_SPOOL_THRESHOLD_BYTES`) keeps was read whole into memory before it was written, so the memory use was up to `max_delta_ratio` times the size of the object. The proxy now writes the delta from the spool file that the encode wrote, on every backend.
- A GET of a large delta object read the whole delta into memory before the decode. The proxy now reads the delta into a spool file first, in the same spool reservation as the output.
- An object stored as a reference (its stored metadata is that of the folder's `reference.bin`) was read whole into memory on every GET, range GET, CopyObject, UploadPartCopy and background copy. Above `DGP_SPOOL_THRESHOLD_BYTES` the proxy now reads it into a spool file, checks its SHA-256 before the first byte, and streams or seeks the file. A background copy of such an object no longer reads the source twice.
- An upload of at most `DGP_SPOOL_THRESHOLD_BYTES` into a folder whose `reference.bin` is larger than that loaded the whole reference into memory. The proxy now writes the upload to a spool file and encodes it against the reference file. When no spool space is free at that moment, the object is stored whole with `x-amz-meta-dg-passthrough-reason: delta-unavailable`. The legacy-reference migration (`/_/api/admin/migrate`) of a large reference reads it from a spool file too.
- An UploadPartCopy with no `x-amz-copy-source-range` now reads the whole source as one range, like a ranged part: a source that changed after the copy conditions were checked fails with `412`, and a large delta source is reconstructed in a spool file, not in memory.

### Changed — A PutObject body is read once, into memory or a spool file

- The proxy used to read the whole body of a `PutObject` request into memory before it stored it, so one upload held up to its own size in RAM (up to `max_object_size`), and a large delta-eligible body was then copied to a spool file as well. The proxy now checks the payload hash, the checksums and `Content-MD5` while the body arrives. A body of at most `DGP_SPOOL_THRESHOLD_BYTES` goes into memory while `DGP_INGEST_MEMORY_MAX_BYTES` has room for it, and any other body goes straight into a spool file, which the store then reads. The RAM of all uploads together is bounded by `DGP_INGEST_MEMORY_MAX_BYTES`, plus fixed buffers. In a bucket that the proxy encrypts, a body in memory is held twice while it is stored (the plaintext and the encrypted copy), so the bound for such uploads is about twice `DGP_INGEST_MEMORY_MAX_BYTES`. A `CopyObject` that copies through the store reads its source the same way. The ETag, `Content-MD5`, checksum and `BadDigest` answers are unchanged.
- A trailer checksum is checked against the body as it arrived. A trailer of an algorithm that the request did not announce is computed from the received body in one more pass, so the proxy still accepts every checksum that it accepted before.
- The checks that need only the request headers run before the body is read: a declared length above `max_object_size` gets `413 EntityTooLarge`, a malformed `Content-MD5` gets `400 InvalidDigest`, a malformed checksum header gets `400 InvalidRequest`, and the bucket quota is checked against the declared length. When the proxy does not know the usage of the bucket yet, it lets the write through and starts a usage scan, as before. That scan can finish while the body uploads, but the check on the exact size after the body does not refuse such a write, so the first write to an unscanned bucket stays optimistic. A body that ends before its declared length gets `400 IncompleteBody`.
- The proxy reads the body before it takes the write lock of the object, as before. A failed check stores nothing, deletes the spool file and gives the memory and spool space back at once.

### Changed — Framed upload bodies are decoded as they arrive

- An upload body in the aws-chunked framing that the proxy decodes itself (an anonymous or open-access `STREAMING-*` upload) now goes through a decoder that reads the body as it arrives. It refuses a chunk header line longer than 4 KiB and a trailer section longer than 16 KiB or 64 lines with `400 InvalidArgument`. AWS SDKs send header lines of about 90 bytes and one or two trailer lines, so no SDK upload reaches these limits. A body whose chunks hold more bytes than `x-amz-decoded-content-length` now fails at the chunk that goes past that length.
- A CopyObject of a large source, a replication or lifecycle copy, and a CLI copy now compute the SHA-256 and MD5 of the object while they write it to the spool file. Before, the store read the whole spool file a second time to compute them.

### Added — The Windows XP theme

- The admin UI has a third theme style, **Windows XP**. In light mode it is Luna: the beige window face, Luna blue title bars on dialogs, drawers and the admin header, glossy buttons with the orange hot-track, the Explorer-style table header, the green Start button in the sidebar footer, a Welcome-screen sign-in page and Luna scrollbars. In dark mode it is Royale Noir. Select the style in the account menu or with ⌘K. The browser saves the choice and applies it before the first paint. **Instrument** stays the default.
- Checkboxes and radios have the XP green tick and dot, the selected file row is Luna blue with white text, the account menu opens with a blue user header, and cards, fields, buttons, segmented controls and alerts have square corners.
- By day the window face and the content are cream, the browser sidebar is the Explorer task pane (a blue pane with the bucket list in a cream box under a pane title bar), and the toolbar is a cream gradient.
- The file details panel is an XP window: a thin Luna title bar with a small icon, the file name and the close button, and an Explorer "Address" bar with the object key under it. The Share and Delete buttons have the XP look. The Analytics hero figure is sized for the wider XP title font.
- The style uses Tahoma, Trebuchet MS and Lucida Console from the system, and falls back to DejaVu Sans where they are not installed. The UI still loads nothing from another origin.

### Changed — Error answers for faults that a retry can clear

- A full disk, a used-up storage quota, a lock that another writer holds, a copy source that changed during the copy, a delta codec timeout and a backend `RequestTimeout` or `OperationAborted` now answer `503` with `Retry-After`. Before, they answered `500 InternalError`. A full disk and a used-up quota answer `503 ServiceUnavailable` with a text that names the condition. The cause goes to the log.
- On an S3 backend, a key that is only spaces or that holds a control character (a tab, a newline) answers `400 InvalidArgument`. A key that MinIO refuses (`XMinioInvalidObjectName`, for example a segment of 300 bytes) answers `400` too. Before, they answered `500`.
- A multipart upload that the backend lost during a copy answers `503`, not `NoSuchKey`/`NoSuchUpload`. `NoSuchUpload` now means only an upload id that this proxy does not know.
- The error text for a write whose metadata is too large now names the length of the last part of the key.

### Fixed — Writes and locks

- Replication writes now count as in-flight writes of their destination bucket, so a maintenance job (a re-encryption, a migration or a metadata backfill) waits for them before it rewrites the bucket. Before, the copies of the event-driven replication and the mirrored deletes (event-driven and scheduled) were not counted, and the job could start while they still wrote, so a migration could lose the newest version of an object. A replication or lifecycle write first counts itself and then checks the bucket, so no write can start in the moment between the check and the count. A write that finds a maintenance job is deferred: its events wait, or the run stops as `deferred` and resumes from its cursor, and no failure is recorded.
- A maintenance job (a migration, a re-encryption that rewrites without conditional writes, or a metadata backfill) waits for these counted replication and lifecycle writes before it starts, and also for the `DeleteObjects` batches and `CompleteMultipartUpload` stores that run on after their request ends. These writes have no request deadline, so when the wait passes `DGP_REQUEST_TIMEOUT_SECS` while such a write is still in flight, the job is deferred: it goes back to the queue, the bucket stays read-only for clients, the proxy logs a warning that names the job, the bucket and the number of writes in flight, and the job tries again later. Only a wait that times out on open client requests alone still fails the job.
- To bound that wait, every copy of the event-driven replication now stops after `replication.object_timeout` (default 30 minutes), as the copies of a scheduled replication run already did, and every lifecycle transition copy stops after 30 minutes. A copy that stops this way is a failure that is tried again later: its event waits, or the lifecycle run records it. A partial object is never stored. With `replication.object_timeout: 0s`, an event-driven copy has no limit.
- A `CompleteMultipartUpload` request for another bucket or key no longer joins a completion that is in flight with the same upload id and part list. It answers `404 NoSuchUpload`, as it does after the completion. Before, it answered `200` with the ETag of the other object, and nothing was stored under its own name. A `CompleteMultipartUpload` request for an upload id that does not exist, or for another bucket or key, now answers `404 NoSuchUpload` at once, before it takes the lock of its key.
- A `DeleteObjects` batch and the store of a `CompleteMultipartUpload` run on after their request ends (a client disconnect or the request timeout), so that they are never cut in half. They now hold a slot of their own, and there are as many slots as `DGP_MAX_CONCURRENT_REQUESTS`. Before, the slot of the request was free again when the request ended, so requests that timed out could leave more batches running than the cap allows. A request waits for a free slot before its batch starts (before it takes any lock of an object), and that wait counts toward its timeout. Known limitation: the slots are shared by all backends. Batches on one slow backend can hold every slot, and then the `DeleteObjects` and `CompleteMultipartUpload` requests for the other backends wait until their timeout.
- The two background queues of the listing facts index (the index writes after uploads, and the cleanup after deletes) hold at most 100,000 entries each. Before, they had no limit, so a slow or unreachable backend let them grow with every upload and delete. A full queue drops the new entry, counts it in `deltaglider_listing_facts_queue_dropped_total` and logs a warning. The index is best effort: a listing shows the stored size of an object whose index entry was dropped until a `HEAD` request writes it, and the periodic cleanup removes the entries that a dropped cleanup left behind.

### Fixed — Listing

- A LIST request on the filesystem backend no longer holds a whole folder in memory. It reads a folder in sorted chunks of 1024 entries and keeps only the chunk and the page. Before, 20 concurrent LIST requests of one key in a folder of 200,000 files used 1.85 GB, and a delimiter other than `/` read the whole prefix. The result of a LIST is the same.
- A key that has a directory named `.dg` (at any depth) is refused on write with `400 InvalidArgument`. Every listing hides such a key, with or without a delimiter, on both backends. Before, a flat LIST showed it, a delimiter LIST hid it, and DeleteBucket answered `409` for a bucket that looked empty. A key that an earlier release stored there can still be read and deleted by name. See the reserved keys table in the S3 API compatibility reference.
- A prefix that starts with `/` lists nothing, with or without a delimiter. The filesystem backend listed the root with the `/` delimiter.
- `max-uploads=0` in ListMultipartUploads lists no upload and answers `<MaxUploads>0</MaxUploads>` (it answered `1`).
- Non-ASCII user metadata is answered as `=?UTF-8?B?…?=` on every backend. An S3 backend (MinIO) sent its own `q` form before.
- A file name of 250 bytes or more is stored as a whole object, never as a delta, because its `.delta` name would pass the 255-byte limit of a file name. Before, the second upload of such a delta-eligible name failed with `400 KeyTooLongError`.
- A backtick or a newline in an object key no longer breaks out of the code span of a Slack notification.

### Fixed — Configuration checks at the boundaries

- A section PUT whose body gives an array, a string, a number or a boolean where a setting holds an object is refused with `400`. `PUT /config/section/storage` with `[]` used to answer `ok: true` and reset the backend to its default.
- A resource in an IAM permission may hold a space, so `releases/my docs/*` is valid. Control characters and other whitespace (such as U+00A0) are still refused.
- A `${env:NAME}` reference in a comment at the end of a line of the YAML file is no longer expanded, so an unset variable in such a comment does not stop the load.
- A presigned URL with an `X-Amz-Expires` outside 1 to 604800 gets `400` also when the proxy runs with `authentication: none`.

### Fixed — The compression-health scan of a large bucket

- The scan of a bucket listed it one page of 1,000 keys after the other. On a backend that answers a page in a few seconds, a bucket with about 90,000 objects took longer than 300 seconds, and the page stopped waiting after 300 seconds with "Scan timed out", although the scan still ran on the server. A bucket that does not fit in one page is now listed as up to 32 key ranges, 8 at a time, and the ranges are split at its folders. The result is the same as before.
- The page no longer stops after a fixed time. The answer of a running scan includes `listed_keys`, the number of keys that the scan listed so far, and the page shows it. The page reports an error only when that number does not grow for 120 seconds.
- The proxy now keeps a scan result for 1 hour instead of 5 minutes. A scan that took longer than 5 minutes could expire before anybody saw its result, and the next visit started the whole scan again. **Re-scan** still starts a new scan.

### Fixed — The page zoomed in on a phone

- iOS Safari zooms the page in when a text field with text smaller than 16 pixels gets focus, and it stays zoomed after the field loses focus. The page then runs past the right edge of the screen. The text fields of the admin pages use 14 pixels, so a tap on a field such as the bucket selector zoomed the page. On a touch screen, text fields now use 16 pixels.

### Fixed — The file browser: selection, copy and move

- An object whose key starts with `folder:` was read as a folder in a bulk action. A bulk delete of an object named `folder:abc/` could remove everything under `abc/`. The browser now gives every row a typed identity (a folder or an object), and no code reads the kind of a row from the text of its key.
- The filter box left checked rows checked after it hid them. The toolbar and the delete dialog counted the hidden rows. The selection now holds only rows that are shown.
- A bulk copy or move wrote over objects that already existed at the destination, and a move then deleted the source. The browser now lists the destination folders before it writes (the direct children of each folder, once per folder, so a large destination costs a few requests) and asks: skip the existing objects, overwrite them, or cancel. The server keeps the promise, not the browser: `POST /_/api/admin/objects/copy` and `/move` take `no_overwrite`, and the server checks each item under the write lock of its destination key. An object that appears after the check, or that the user cannot see in a listing, is never replaced. The answer has `skipped` (a count) and `skipped_items` (the first 100); a skipped item is not a failure, and a move keeps its source. Only an answer of "overwrite" sends the items it names without `no_overwrite`. A destination that the user may not list no longer stops the run: the items go with `no_overwrite`, and the answer says how many the server skipped.
- Dropping files or folders that the browser could not read skipped them with a message in the browser console only. The upload went on with a partial set and gave no reason. The page now shows a warning that names the skipped paths (F62).
- The share dialog showed the plain object URL under "Signed link ready" and "Expires in 7 days" when the signing of the link failed. That URL is not signed and never expires. The dialog now shows the error (F60).
- A user who signed in within five seconds after another user got the bucket list of the first user, from the 5-second cache of the bucket list, and also the bucket origins (the backend and the real bucket name) of the first user from the query cache. Both caches now follow the credentials and the endpoint and are dropped when the client changes (F61).
- The HTML preview said that the page cannot send requests when scripts were off. With "Load remote content" on, the page loads images, fonts and styles from other https sites, and each load is a request. With scripts on, a page can send a request by moving itself to another address. The note now states both limits. The page still cannot read the session or the credentials (F48).

### Fixed — IAM edits in the admin GUI

- Saving a user edit sent two requests: the change, then `rotate-keys`. When the new access key belonged to another user, the second request failed after the first had changed the user, and the error blamed "the name". `PUT /_/api/admin/users/:id` now also takes `access_key_id` and `secret_access_key`, and `PUT /_/api/admin/groups/:id` takes `add_member_ids` and `remove_member_ids`: an edit is one request and one transaction, and a refusal of any part changes nothing. A UNIQUE conflict now names its column ("the access key id is already in use"). A group edit sends the members that the admin added or removed, never the whole member list, so it does not undo a change that another admin, a peer node or an OIDC login made after the form opened. A key rotation (the edit and `POST /users/:id/rotate-keys`) is one code path and refuses an empty secret with `400`. The `update_user` audit entry is written after the IAM index rebuild, like the other IAM writes.
- Deleting a user, or cloning one with its group memberships, refreshed the users list only. The groups list still showed the old members until a reload. Both lists now refresh after every IAM mutation that reaches them (F63).
- "Remove bootstrap credentials" left the access section editor on its old version. The next Apply failed with `409` and a false "changed in another tab" dialog. The editor now reads the new version after the removal (F47).

## v2.1.0 — 2026-11-01

### Upgrade steps for 2.1.0 (read before you upgrade)

- **Delete `plaintext_reads` from the configuration.** The field is removed. A configuration that still has it fails to load, so the proxy does not start. Find the lines with `grep -n plaintext_reads deltaglider_proxy.yaml` and delete each one. A bucket that still holds plaintext objects needs its conversion window: run its re-encrypt job to the end on the old release first, or after the upgrade open the window with `POST /_/api/admin/jobs/reencrypt` and `"open_window": true`. See [How to upgrade](docs/product/how-to/upgrade.md#the-conversion-window-replaces-a-read-setting-210).
- **Check that each backend of encrypted buckets supports atomic writes.** Encryption with a proxy key now needs a backend that enforces conditional writes. A bucket that encrypts on a backend without them, such as Backblaze B2, becomes read-only: reads keep working, and writes get `403`. To make such a bucket writable, migrate it to a backend with atomic writes. AWS S3, MinIO, Hetzner Object Storage and filesystem backends support them. See [How to upgrade](docs/product/how-to/upgrade.md#encryption-needs-atomic-writes-210).
- **Give a user that creates or deletes buckets a rule on the bucket name.** An Allow rule on `releases/*` no longer allows `CreateBucket` or `DeleteBucket` of the bucket `releases`. These requests now need a rule whose resources hold the bare bucket name (`releases`) or `*`. LIST requests, batch deletes and browser form uploads into the bucket still work with `releases/*` alone. See [How to upgrade](docs/product/how-to/upgrade.md#a-rule-on-bucket-no-longer-allows-createbucket-or-deletebucket-210).
- **Check replication rules whose destination contains their source.** A rule whose destination is on the same storage as its source, with a destination prefix that is equal to the source prefix or a parent of it, no longer runs: each run fails at its start. The proxy still starts with such a rule and logs a warning, but `config lint` reports it as an error, and a config change that makes a new one is refused. See [How to upgrade](docs/product/how-to/upgrade.md#a-replication-destination-that-contains-its-source-210).
- **Remove an alias before you move a bucket to another backend.** A migrate job of a bucket whose storage another bucket name also serves (through an `alias`) is now refused with `409`. See [How to upgrade](docs/product/how-to/upgrade.md#a-migrate-of-an-aliased-bucket-210).
- **Kubernetes operator: apply `deploy/crd.yaml` and then `deploy/operator.yaml`.** The new ClusterRole allows `patch` on Secrets and the management of NetworkPolicies, and the new custom resource definition makes `spec.storage` immutable and adds `spec.router.networkPolicy`. With the old ClusterRole, an operator that must add the config DB key to an existing `<name>-bootstrap` Secret fails every reconcile with `403`. See [How to upgrade](docs/product/how-to/upgrade.md#the-kubernetes-operator-210).

### Fixed — Conditional writes on Hetzner Object Storage (Ceph RGW)

- Hetzner Object Storage, which runs Ceph RGW, refuses a `PUT` whose `If-Match` holds the correct ETag in quotes, the form that S3 returns, with `412 Precondition Failed`. It accepts the same ETag without quotes. Before this fix, the capability probe read that `412` as a refusal of the condition, so the verdict of a Hetzner backend was `non-cas`: its encrypted buckets would have been read-only, a coordination bucket on it would have stopped the start, and every conditional write on it would have looked like a lost race. The probe now tries the ETag without quotes when the quoted form fails, and it checks that a wrong ETag without quotes is still refused. Such a backend gets the verdict `cas-verified` with `if_match: unquoted`, and every conditional request of the proxy to it sends the ETag without quotes: the re-encrypt rewrites, the fenced writes of `reference.bin`, the key claim, the conversion marker, the source-conditional copies, the leases, the reference locks, the encryption witness and the config DB sync. AWS S3 and MinIO keep the quoted form, and their probe is unchanged. The backend card and `GET /_/api/admin/backends` show the form in `capability.if_match`. The probe of such a backend sends 11 requests instead of 7. See [The `If-Match` form](docs/product/how-to/backend-capability-validation.md#the-if-match-form-and-backends-that-ignore-it-on-delete).
- Hetzner also ignores `If-Match` on `DELETE`: a `DELETE` with a wrong ETag deletes the object. The proxy now reads an object before each delete that must not remove a newer version, unless the probe proved that the backend enforces the condition on `DELETE`: the removal of a key claim or a conversion marker, and the delete of an object version that a lifecycle, migrate or admin job checked first. A backend that the proxy never probed reads first too, which costs one `HEAD` per such delete. The releases of leases and reference locks already read first on such a backend. A write by another instance between the read and the delete can still be deleted; the window is the time between the two requests.
- A renewal of a reference lock that got `412` read the lock back, and it counted the renewal as done when the lock was still its own and live. When the backend refused the `If-Match` form and wrote nothing, that read showed the same object with the old expiry, so the holder believed in an extension that never happened. A renewal now counts only when the read shows a new ETag. Otherwise the heartbeat tries again.
- The witness of the coordination bucket now records the `If-Match` form. A witness from an older release does not, so the first boot of this release probes the coordination bucket once more and rewrites the witness.

### Changed — Turning on encryption converts the objects that a bucket already holds

- A config change that makes a bucket with objects encrypt with a proxy key (`aes256-gcm-proxy`) now starts the conversion of those objects by itself. This applies to every config write: a section `PUT` (the admin UI), `POST /_/api/admin/config/apply`, `config apply`, the backend and bucket edits, and a backup restore. Before the change commits, the proxy opens a conversion window: a sealed marker in the bucket (`.dg/facts/!!conversion` on S3, `.dg-conversion` on a filesystem backend) that records a cutoff from the backend's clock and a deadline 7 days later. After the change commits, the proxy queues one re-encrypt job for each bucket. An empty bucket starts nothing.
- While the window is open, clients read an object without encryption only when the backend stored it before the cutoff, plus 300 seconds. The proxy takes that time from the backend itself (S3 `Last-Modified`, the file time on a filesystem backend), so an object that someone puts on the backend later is refused. The re-encrypt job reads and converts every object. It reports each object that clients could not read as adopted after the cutoff: on the **Failures** tab of its run, in the audit log, in the run summary and in `deltaglider_conversion_adopted_after_cutoff_total`. `deltaglider_plaintext_reads_total{outcome}` counts the plaintext reads that the window served or refused.
- The job closes the window when it converted every object. When objects fail, the window stays open, and **Resume** (`POST /_/api/admin/jobs/reencrypt` for the bucket, with `"open_window": true`) runs the job again. A resume gives the window a new deadline and keeps the original cutoff. When the deadline passes before the job finishes, clients get errors for the plaintext objects that are left, until you resume. A key rotation keeps an open window. See [Plaintext objects in a bucket that encrypts](docs/product/reference/encryption.md#plaintext-objects-in-a-bucket-that-encrypts) and [the conversion window in the threat model](docs/product/explanation/encryption-threat-model.md#the-conversion-window).
- The response of the write names each conversion in `conversions`: the bucket, the run id of the window, whether the window was already open (`reused`), the id of the re-encrypt job (`job_id`), and whether the backend keeps old versions of the bucket (`versioned`). The validate endpoints return the buckets that the write would convert, with the number of objects in each (counted up to 10,000), and the admin UI shows that number in its confirmation dialog.
- A job other than a delete that is active on such a bucket refuses the write with `409`, and the error names the job. When the window of one bucket cannot be opened, the write fails, and the proxy removes the windows that the same write opened. When another job becomes active between the check and the queue, the write succeeds with a warning, and the window waits for **Resume**.
- On a backend that keeps old versions of a bucket (versioning enabled or suspended, for example Backblaze B2), the plaintext objects stay on the backend as noncurrent versions after the job. The job can delete them in a new last phase, `purge-versions`: select **Also delete the old unencrypted versions** in the admin UI dialog, send the header `X-DGP-Purge-Plaintext-Versions: true` with the config write, or send `"purge_plaintext_versions": true` to `POST /_/api/admin/jobs/reencrypt`. The phase runs only when the job converted every object. It deletes only noncurrent versions without encryption of keys whose current object is encrypted, never a current version and never an encrypted one. A deleted version cannot be restored. See [Old versions on a versioned backend](docs/product/reference/encryption.md#old-versions-on-a-versioned-backend).
- `POST /_/api/admin/jobs/reencrypt` also takes `"open_window": true`. It checks first that no job is active on the bucket, then opens the window, or keeps the window of the bucket with its run id and its cutoff (also one whose deadline passed): this is **Resume**. When it created a window and then cannot queue the job, it removes the window again.
- A job owns a window only through its run id, which the config write, the restart or the `open_window` request stores in the job. Only that job extends the deadline and closes the window. A plain re-encrypt job, for example after a key rotation, never extends or closes a window.
- In a bucket that encrypts, the job reports every object and delta reference that clients could not read, also when the bucket has no window of the job's run (no marker, a marker of another run, a deleted or replaced marker). Only a bucket that stores plaintext converts such objects without a report. The job row counts every adopted object, and the **Failures** tab keeps the first 100 of them; these rows never push a failed object out of the tab.
- A config write that starts a conversion over a marker that is still there (from another instance, a passed deadline, or a conversion that stopped) keeps the run id of the marker and writes a new cutoff and deadline into it. A config write that makes a bucket stop encrypting removes its marker. Without this, a later write would reuse an old marker with its old cutoff, so clients could not read the plaintext that the bucket stored in between.
- A restart from a config file that makes a bucket encrypt starts its conversion too, for deployments that the Kubernetes operator, a Helm chart or a GitOps pipeline restart. After the start, the proxy checks the first 100 objects of each bucket that encrypts. When it finds plaintext, no encrypted object, no key claim and no marker, it opens the window and queues the job, with the audit entry `encryption_conversion_opened` by `boot`. For any other bucket, it logs a warning that names the reason. `DGP_BOOT_PLAINTEXT_CHECK=false` turns the check off. See [A conversion that a restart starts](docs/product/reference/encryption.md#a-conversion-that-a-restart-starts).
- With several instances, each instance that applies the change queues its own job of the same run, and the jobs skip the objects that are already encrypted. See [A conversion on several instances](docs/product/reference/encryption.md#a-conversion-on-several-instances).
- The field-level `PUT /_/api/admin/config` returns `conversions` too. `config apply` prints the warnings that the running config already produces (`existing_warnings`), so a standing warning shows on every apply. The response of a write that starts a conversion no longer also says "start the re-encrypt job" for that bucket. When the backend does not answer `GetBucketVersioning`, the validate and the write say so in a warning, instead of treating the bucket as not versioned.
- The bucket list (`GET /_/api/admin/buckets`) reports `effective_encryption.conversion`: whether the window is open, its cutoff, deadline and run id, the re-encrypt job of the bucket on this instance with its progress, and the number of objects adopted after the cutoff. The bucket card and the backend card show the progress, **Resume**, and a warning when the deadline passed.
- A metadata backfill of a bucket that holds a conversion marker is refused with `409`, because it would move the stored time of the plaintext objects past the cutoff.
- **Removed:** the `422` refusal of a change that makes a bucket with plaintext history encrypt, the `X-DGP-Confirm-Plaintext-Refusal` header and the `config apply --confirm-plaintext-refusal` option. A script that passes the option must drop it, because it is an unknown argument now. The admin UI no longer offers **Refuse unencrypted objects**.
- **Removed:** `encryption.plaintext_reads`, with `serve` and with `refuse`, on a backend and on a bucket. The conversion window replaces it. A configuration that still has the field fails to load, with an error that names the field and says to delete the line: the proxy does not start with such a file, `config lint` and `config apply` fail, and a section or document apply answers `400`. Delete the line before you start this release. A bucket that still holds plaintext objects then needs its conversion window: run its re-encrypt job to the end on the old release first, or open the window after the upgrade with `POST /_/api/admin/jobs/reencrypt` and `"open_window": true`. The bucket and backend views no longer report `serves_plaintext`. See [How to upgrade](docs/product/how-to/upgrade.md#the-conversion-window-replaces-a-read-setting-210).

### Changed — The re-encrypt job never overwrites a client write, and keeps the bucket writable

- Every rewrite of the re-encrypt job is now conditional on the version of the object that the job read. On an S3 backend, the job sends its `PUT` with `If-Match` and the ETag of its read. On a filesystem backend, it checks the version of the file under the write lock of the object, which every write of that object takes. The job writes the same stored form that it read (an object stays a delta or a plain object), and it rewrites delta references in the same way under the lock of their deltaspace.
- When a client writes or deletes an object after the job read it, on any instance, the backend stores nothing for the job, and the object stays as the client left it. A write through an instance that encrypts the bucket is already encrypted. The job counts such an object as skipped and in `objects_skipped_changed` of its run (`GET /_/api/admin/jobs/maintenance:<id>/runs`, and the bucket status), and the run summary names the count. It is never a failure. Before, the job could overwrite a write that another instance took, with the older object that the job had read.
- On a filesystem backend, and on an S3 backend whose conditional writes are proven (its capability verdict, or the capability probe, which the proxy now runs when it queues the job), the job no longer takes the write gate: uploads and deletes to the bucket go on while the job runs, with no `503 SlowDown`. A backend that does not enforce conditional writes, or one that the probe cannot check, keeps the gate as before. `writes_blocked` in `GET /_/api/admin/jobs/bucket/:bucket` says which case applies. See [Conditional rewrites and the write gate](docs/product/reference/encryption.md#conditional-rewrites-and-the-write-gate).
- A re-encrypt rewrite now costs one `HEAD`, one `GET` and one conditional `PUT` for each object, one request less than before: the job no longer reads the object again after the write.
- The capability probe now deletes every version of its probe key on a bucket that keeps versions. Before, it left the probe writes as noncurrent versions and a delete marker under `.deltaglider/_cwprobe/` in the probed bucket.

### Changed — Encryption needs a backend with atomic writes

- Proxy encryption (`aes256-gcm-proxy`) now works only on a backend whose conditional writes the proxy proves. The proxy rewrites encrypted objects in place when it converts a bucket or rotates a key, and each rewrite is conditional on the version that it read. On a backend that ignores the condition, a rewrite could overwrite a newer client write. Native SSE modes are not affected, because the backend encrypts those objects itself and the proxy never rewrites them. See [Encryption needs atomic writes](docs/product/reference/encryption.md#encryption-needs-atomic-writes).
- A fresh probe of the backend now runs before each action that turns proxy encryption on, changes its key, or keeps a conversion going: a config apply or validate (section, document, `config apply`), a bucket create, `POST /_/api/admin/jobs/reencrypt` (also with `"open_window": true`, the **Resume** button), a migrate whose target would hold the encrypted bucket, and the conversion that a restart starts. The probe runs on one instance too. A backend whose probe says non-CAS, or that the probe cannot reach, refuses the action with `409`. The body has an `atomic_writes` object with the backend, the probe result in plain words and the doc link; a bucket create and a migrate answer `"error": "atomic_writes_required"` with the same object. The text tells "the backend does not support atomic writes" (`non-cas`) apart from "the proxy could not verify them" (`unknown`). For a bucket that the configuration does not name, the proxy asks the storage router which backend holds the bucket, and it probes that backend. A refused boot conversion writes the audit entry `encryption_conversion_refused`.
- A backend that drops the connection on a conditional `PUT`, as Backblaze B2 does, is now read as non-CAS when a plain `PUT` of the same key works, and as unknown when it does not. Before, the dropped connection always read as "could not be verified".
- **Read-only buckets.** A bucket that already encrypts with the proxy on a backend that does not support atomic writes (verdict `non-cas`) becomes read-only. Reads keep working. S3 writes (PUT, DELETE, DeleteObjects, multipart, CopyObject into the bucket, DeleteBucket), form POST, admin bulk copy, move and delete, delete jobs and metadata backfills get `403`. Lifecycle writes into the bucket wait, and a re-encrypt answers `409`. A migrate out of the bucket is allowed: it is the way to make the bucket writable again. An S3 `CreateBucket` of a bucket that would encrypt with the proxy on such a backend gets `403` too, and the proxy does not create it. An S3 client gets a fixed sentence without the backend's name or address; the admin API and the log name the backend and the probe result. `read_only_buckets` and the `read_only` reason cover every read-only bucket, also a bucket without a policy that inherits the encryption of its backend. See [How to upgrade](docs/product/how-to/upgrade.md#encryption-needs-atomic-writes-210).
- **Pending writes (`503`).** While a backend of encrypted buckets has no verdict yet, or the probe could not reach it (`unknown`), the writes to those buckets get `503 SlowDown`, which S3 clients retry, and reads are served. An unknown verdict no longer makes the buckets read-only. A failed probe never replaces a `cas-verified` or `non-cas` verdict of the same backend definition, so a network error does not stop the writes of a backend with atomic writes.
- **When the proxy probes.** At start, the probe of the backends of encrypted buckets runs at once, all backends at the same time, in parallel with the boot health check; the start waits for them up to 3 seconds. One probe has one deadline of 15 seconds in total (5 seconds of it for the bucket listing), so the `503` window of an S3 backend at start lasts at most about 15 seconds. After a config change, the proxy probes a backend without a verdict for its new definition. A backend that the probe could not reach is probed again after 5 seconds, doubling to every 60 seconds, and at once when the health check sees it recover. A `cas-verified` or `non-cas` verdict is no longer probed again every 10 minutes: only **Check again**, a config change that redefines the backend, and a restart probe it. On a versioned bucket (every Backblaze B2 bucket keeps versions), the timer left a probe key version in the bucket every 10 minutes.
- **Verdicts per definition.** The proxy keeps the verdicts per backend name and backend definition (up to 4 definitions of one name, the running one never removed). A validate or apply that probes changed credentials or a changed endpoint no longer removes the verdict of the running definition, which made its encrypted buckets answer `503` for up to 10 minutes.
- **The write rule judges the real backend.** A write to a bucket that the configuration does not name is now judged against the backend where the storage router finds the bucket. Before, after a start, a config apply, a `CreateBucket` or a `DeleteBucket`, the rule used the default backend until the router had resolved the bucket, so a write to an encrypted bucket on another backend without atomic writes was accepted. When the router cannot tell where the bucket is, the write gets `503 SlowDown` unless every backend whose own storage encrypts with the proxy has proven atomic writes. The re-encrypt job probes and judges the backend that the router finds too.
- **`/_/ready`** reports `atomic_writes` per backend of encrypted buckets (`checking`, `unverified`, `supported`, `unsupported`). The state never makes the proxy not ready.
- A probe that ran out of time now removes every version of its probe key, as a probe that finishes does.
- In an encrypted bucket on a backend without proven atomic writes, the proxy no longer writes listing tokens or a key claim.
- **Replication into a read-only destination.** The rule now shows `deferred` with the reason (`detail.deferred` in `GET /_/api/admin/jobs`, and the Jobs page), and the proxy logs one warning each time the reason changes. The event consumer no longer holds the rule's events, which stopped the rule's cursor and the pruning of the outbox for good; it skips them and makes the rule due, and the next scheduled run after the destination accepts writes copies what it skipped. Only a maintenance job that rewrites the destination still holds the events, because it ends on its own. A lifecycle rule whose bucket refuses writes shows `deferred` too. See [Replication reference](docs/product/reference/replication.md).
- **Migrate out of a read-only bucket with plaintext history.** The migrate job now reads the source as a job, so plaintext objects that the bucket holds from before its encryption are copied too: they are encrypted on the target, and each one is reported as adopted (Failures tab, audit entry, `objects_adopted`). Before, every such object failed the copy, and the bucket stayed read-only.
- A re-encrypt run that cannot save its switch to the write gate now stops, and runs again later. Before, it went on without the gate and with unconditional writes allowed.
- New endpoint `POST /_/api/admin/backends/:name/capability-probe` (**Check again** on the backend card) runs the probe now and returns `{backend, capability, probe_result, read_only_buckets}`. A backend that now proves atomic writes makes its encrypted buckets writable at once, without a restart. `GET /_/api/admin/backends` lists `read_only_buckets` per backend, a filesystem backend reports `capability: {verdict: "cas-verified", via: "local-filesystem"}`, and `GET /_/api/admin/buckets` has a `read_only` reason on each read-only bucket.
- The admin UI disables the proxy-AES options of the bucket encryption, the create-bucket dialog and the backend encryption editor on a backend whose verdict is not CAS, and shows the server's reason with a link **How to check a backend**. The create-bucket dialog moves its selection to **Off** when the backend's encryption is not available, and **Check again** inside the dialog refreshes it. The bucket card and the backend card show **Read-only** with the reason; a backend card shows **Checking atomic writes…** while a backend of encrypted buckets has no verdict. **Resume** and **Rotate key** are disabled with a visible reason on a read-only bucket. An upload, copy or move that the proxy refuses because a bucket is read-only or pending shows the proxy's sentence, not a generic permission error. Links to the documentation show a label instead of the URL. The re-encrypt dialogs no longer say that uploads and deletes get a temporary `503` for a job that encrypts; that sentence stays only for a decrypt job on a backend without atomic writes. The migrate dialog of a read-only bucket says that writes stay refused (`403`) until the switch-over.
- On a backend without proven atomic writes, `effective_encryption.bucket_modes` (`GET /_/api/admin/buckets`, the create preview) and `bucket_encryption_modes` (`GET /_/api/admin/backends`) no longer offer `aes256-gcm-proxy`. `effective_encryption` carries the backend's `capability`, `capability_words` (the verdict in the server's words) and a `proxy_unavailable` reason, and `GET /_/api/admin/backends` carries `capability_words`, `proxy_unavailable` and `atomic_writes_checking` for each backend, also on the synthesized single backend, so the bucket card disables the bucket key with the reason and **Check again**. The bucket card's header pill says **Read-only**; the reason is its hover text and the visible text of the open card. On such a backend the boot warning of an encrypted bucket with plaintext history now says to move the bucket with a migrate job, not to start the re-encrypt job that the backend refuses.
- A browser form POST now checks the policy signature before the client-write gate (`replication_target_only` and read-only buckets), so the `403` that names the bucket's configuration goes only to a signed request. An unsigned form gets the authentication error.

### Fixed — Encrypted objects without a listing token list their real size

- On an encrypted S3 backend, the proxy lists an object with the size and the ETag from its listing token. An object without a token was listed with its stored size. For an object stored as it is, that was the size of the ciphertext, and for a delta it was the size of the delta, so a 4 GB object could show as 46 bytes. A tool that compares sizes, such as `rclone sync`, then copied the object again. An object has no token when the write of its token failed, when it was stored before listing tokens existed, or when its key is longer than about 900 bytes.
- A LIST request now computes the exact size of an object that is stored as it is from its stored size, because the encrypted format adds a fixed number of bytes for each 64 KiB. This needs no extra request. The proxy does this only in a bucket that serves no plaintext, because in other buckets the object can be plaintext.
- A LIST request sends a `HEAD` request for up to 8 deltas without a token on each page, and it lists their size and ETag. The proxy then writes the missing token again, so the next LIST request needs no `HEAD` request. The proxy writes the tokens of the other objects without a token in the background.
- The folder usage and the quota use the computed sizes too, so their totals are exact for objects stored as they are.
- A failed request that reads the listing facts index is now sent once more. Before, one failed request made the whole listing page show stored sizes.
- Two new counters show these cases: `deltaglider_listing_token_misses_total` and `deltaglider_listing_facts_read_errors_total`. See [Metrics](docs/product/reference/metrics.md).

### Security — An Allow rule on `bucket/*` no longer allows CreateBucket or DeleteBucket

- A bucket-level request has no object key, so a rule with the resource `releases/*` does not match it on its own. To let such a user list the bucket, the proxy asked the policy again with the resource `releases/` when no rule matched, and `releases/*` matched that. This second check applied to every action, so a user with `"actions": ["*"]` on `releases/*` could also create and delete the bucket `releases`. The second check now applies to every action except `admin`. `CreateBucket`, `DeleteBucket` and the other bucket-level `PUT` and `DELETE` requests need a rule whose resources hold the bucket name itself (`releases`) or `*`. A LIST request, a batch delete (`POST ?delete`) and a browser form upload are bucket-level requests for `list`, `delete` and `write`, so they still work with `releases/*` alone. A Deny rule on `releases/*` with a condition still wins on the second check. See [Resources](docs/product/reference/iam-permissions.md#resources).

### Fixed — A replication rule never deletes its own source

- A rule such as `releases/builds/nightly/` → `releases/builds/` with delete replication listed the source objects as objects of the destination, because `builds/nightly/` is a folder inside `builds/`. These objects had no twin at the source side, so the first run deleted the source objects, and the second run deleted the copies. Two bucket names that an `alias` points at one real bucket had the same effect. A rule whose destination is on the same storage as its source (the same real bucket on the same backend), with a destination prefix that is equal to the source prefix or a parent of it, is now an error. A config change that makes such a rule is refused, also a bucket change, such as a new `alias`, that makes one. A configuration that already holds such a rule still loads with a warning, so the proxy starts, but every run of the rule fails at its start with a failure entry, and the event consumer sends nothing for it. As a second guard, the walk never deletes a destination object that is a source object on the same storage. The earlier warning that a self-loop is "skipped at runtime" is gone, because a self-loop is one case of this check. See [Replication reference](docs/product/reference/replication.md#static-validation-configcheck).
- The warning about two rules that write into overlapping destination prefixes now compares the real storage, so two bucket names that alias one real bucket count as one destination.

### Changed — A replication run deletes nothing when the source lists empty

- A faithful-mirror rule deletes each destination object that is absent at the source. When the listing of the source succeeds but shows no objects, for example because of a wrong route or a different configuration on another instance, every destination object is absent at the source, so one run deleted the whole copy. When the source lists no objects and the destination holds some, the run now deletes nothing, and it records a "deletes held" entry with the number of objects that it kept in the rule's failures. When the source is empty on purpose, delete the destination objects by hand. A run that resumes from a cursor lists the source only from its resume position, so it can also hold its deletes while the source is not empty; the next complete pass does those deletes. The event consumer still mirrors each delete event. See [Replication reference](docs/product/reference/replication.md).

### Fixed — A migrate job refuses a bucket that another bucket name shares

- A migrate job blocks writes to the bucket that it moves and copies only that bucket. When another bucket name points at the same storage through an `alias` (for example `downloads` with `alias` set to the real bucket of `releases` on the same backend), the writes through the other name were not blocked and not copied, and the cleanup or the mirror step on the destination deleted them. `POST /_/api/admin/buckets/:bucket/migrate` now answers `409` with the other bucket names. The job checks again before every cleanup sweep and every page of the mirror step, because a config change can add an alias while the job runs: in the mirror step the job fails before the switch, and in the cleanup it stops deleting and finishes with a note. See [How to move a bucket to another backend](docs/product/how-to/move-a-bucket-between-backends.md).
- `ListBuckets` now lists every bucket name of an aliased storage. Before, it showed one of the names, and which one depended on the order of an internal table. The admin bucket lists use the same rule.

### Fixed — A merge of a backup adds each group mapping rule once

- A restore with `iam=merge` inserted every group mapping rule of the backup again, so a second merge of the same backup doubled the rules. A merge now skips a rule when the instance has a rule with the same provider, priority, match and group. The proxy also skips a rule whose OIDC provider is not in the backup. Before, it stored such a rule without a provider, and a rule without a provider applies to every provider. The restore result counts these rules in `rules_created` and `rules_skipped`. See [How to back up and restore](docs/product/how-to/back-up-and-restore.md).

### Added — `advanced.public_url` sets the OAuth callback URL

- The proxy built the OAuth callback URL from the `Host` header of the request, so a client could choose the host in that URL, and only the redirect registration at the identity provider limited it. When `advanced.public_url` (or `DGP_PUBLIC_URL`) is set, the callback URL is always `<public_url>/_/api/admin/oauth/callback`, and the proxy ignores the `Host`, `X-Forwarded-Host` and `X-Forwarded-Proto` headers for it. Without the setting, the behaviour does not change, and the proxy logs a warning at startup when an OAuth provider exists. `GET /_/api/admin/config` reports the URL in `oauth_callback_url`, and the SSO form shows that URL as its **Callback URL**. See [`public_url`](docs/product/reference/configuration.md#public_url) and [How to set up SSO](docs/product/how-to/set-up-sso.md).

### Changed — A warning when a TLS proxy in front is not trusted

- Behind a reverse proxy that terminates TLS, the listener of the proxy is plain HTTP, so the proxy sets the `Secure` flag on its session cookie only when a trusted `X-Forwarded-Proto: https` header arrives. When `DGP_SECURE_COOKIES` is not set and such a header arrives from an address that is not in `DGP_TRUSTED_PROXY_CIDRS`, the cookie gets no `Secure` flag. The proxy now logs one warning in this case, and the warning names the settings. The default does not change, because a plain-HTTP setup for development would lose its session cookie. See [How to serve TLS](docs/product/how-to/serve-tls.md).

### Fixed — The `s3` verbs of the CLI

- `s3 sync` left every key whose name ends in the text `reference.bin` out of the source listing, so a `--delete` removed a client file such as `docs/api-reference.bin` from the destination. Only a key whose last path segment is exactly `reference.bin` is now internal.
- The `--secret-access-key` flag is deprecated, because other users on the same host can read a command line (for example with `ps`). When you use the flag, each `s3` verb prints a warning to stderr. The next major release removes the flag; set `AWS_SECRET_ACCESS_KEY` or use a profile instead.
- The verbs `cp`, `sync`, `rm` and `migrate` change the same `reference.bin` baselines as the proxy, but each process keeps its prefix locks in its own memory. So when `rm` deletes the last object of a prefix, a delta that the proxy stores at the same moment can lose its baseline. Running these verbs on prefixes that a live proxy writes is not supported. Each of these verbs now prints this rule once to stderr before its first request, unless you pass `--quiet` or a dry run, and their `--help` says it too. See [CLI reference](docs/product/reference/cli.md).

### Fixed — The conversion view and the database recovery

- When the backend did not answer `GetBucketVersioning`, the bucket card read the bucket as not versioned, so **Resume** never asked about the old unencrypted versions. The conversion view now reports `versioning_error`, and **Resume** shows the error and asks the question anyway. The job reads the versioning again before it deletes old versions.
- The database recovery (`POST /_/api/admin/recover-db`) wrote the downloaded config DB to a fixed file name next to the database, which followed a symbolic link and could be readable by other users. It now writes a temporary file with mode `0600` that it creates on its own, and it removes the file at the end.

### Added — Kubernetes operator 0.3.25: a ClusterRole fix, immutable storage, an optional NetworkPolicy

- The reconciler patches the `<name>-bootstrap` Secret to add the config DB key (`dbKey`) when the Secret does not have it, but the ClusterRole allowed only `get` and `create` on Secrets. Every reconcile then got `403`, and the operator changed nothing in the cluster. The ClusterRole of operator 0.3.24 and later allows `patch`. Apply the new `deploy/operator.yaml` to get the new ClusterRole and image together.
- A StatefulSet refuses a change to its volume claim templates, so a change of `spec.storage` made every later reconcile fail. The custom resource definition now refuses a change of `spec.storage` after the resource is created. A failed reconcile now sets the phase to `Degraded` with the error in `status.message`. Before, the resource could stay `Ready`.
- `spec.router.networkPolicy: true` makes the operator create a NetworkPolicy `<name>-proxy`, so the proxy pods accept connections only from the router pods of the same resource, on port 9000. A client in the cluster then cannot bypass the router and its per-directory pinning. The policy also blocks a Prometheus that scrapes the pods directly, so it is off by default. See [How to scale out with the Kubernetes operator](docs/product/how-to/scale-out-with-the-kubernetes-operator.md).

### Added — The Editorial theme, and fonts that the UI bundles

- The admin UI has a second theme style, **Editorial** (cream paper, Fraunces headlines, coral accents), in light and dark. **Instrument** (navy and teal) stays the default. Select the style in the account menu or with ⌘K. The browser saves the choice and applies it before the first paint.
- The UI loaded its fonts from Google at runtime. An installation without internet access fell back to other fonts, and every browser that opened the UI told a third party about it. The fonts are now part of the binary, so the UI loads no font from another site.
- Text on coloured chips and on the savings bar of the dark theme had a contrast between 1.7:1 and 2.5:1. It now uses ink colours that pass the contrast checks in every theme.

### Fixed — Interface

- A file deleted in the object inspector came back in the list when a listing request was in flight during the delete, until the next refresh 60 seconds later. The browser now drops the answer of the older listing.
- The status of a job is on one line in the Jobs list: the tag and the outcome words, with the full text in the hover title.

### Changed — Releases

- The release workflow now runs `cargo audit` and `cargo deny check` before it builds. The merge gate does not run them, so before this change a release could ship a crate with a known RustSec advisory.
- `SECURITY.md` now says what the provenance covers: the binary archives, `SHA256SUMS.txt` and the SPDX SBOM (`sbom-spdx.json`). The Docker images carry no provenance or SBOM attestation. Report a vulnerability through GitHub private vulnerability reporting.

## v2.0.23 — 2026-10-31

### Added — A preview of HTML files

- A double-click on an `.html`, `.htm` or `.xhtml` object shows the page as a browser renders it, in a frame inside the preview window. **Source** shows the markup as text. The preview opens pages up to 5 MiB.
- The page runs isolated from the console. It has its own origin, so it cannot read your session, your credentials or the console page, and it cannot send requests or submit forms.
- The page's scripts do not run, and it loads nothing from the network, until you turn on **Run scripts** or **Load remote content** for that preview. Remote content loads over https only.
- Images and styles that the page names with a relative path do not load in the preview, because the preview has no address in the bucket to resolve them against.

## v2.0.22 — 2026-10-31

### Changed — The bucket list with many backends

- Each backend is one card in the bucket list. Its header shows the backend type, its name and its number of buckets, and it stays at the top of the list while you scroll through its buckets. The buckets are indented under the header.
- A filter box above the list finds a bucket by name when there are 8 buckets or more. A backend group with a match opens.
- **Collapse all** and **Expand all** fold or open every backend group at once.
- When the list opens, it scrolls to the bucket that is open. A collapsed group that holds the open bucket shows its name in the accent colour, with a dot.

## v2.0.21 — 2026-10-31

### Added — More file types are stored as deltas, and a bucket can change the list

- The proxy now tries a delta for disk and firmware images (`.bin`, `.img`, `.raw`, `.vmdk`, `.qcow2` and more), executables and libraries (`.exe`, `.dll`, `.so`, `.dylib`, `.wasm`), model weights (`.safetensors`, `.gguf`, `.onnx`, `.ckpt`, `.pt`, `.pth`, `.h5`, `.npy`, `.npz`), ZIP-based packages (`.apk`, `.aab`, `.ipa`, `.whl`, `.nupkg`, `.vsix`, `.xpi`) and database files (`.sqlite`, `.db`). Before, only `zip`, `tar`, `jar`, `war`, `ear`, `dmg`, `iso`, `sql`, `dump`, `bak` and `backup` were tried, so firmware and model files were always stored whole. A delta that is not small enough (`max_delta_ratio`) is still stored whole, so a new type costs encode time, never space. See [Delta-eligible file types](docs/product/reference/configuration.md#delta-eligible-file-types).
- A bucket adds or removes types with `delta_extensions: {add: [...], remove: [...]}`, also in the **File types** field of the bucket's **Advanced** settings. `GET /_/api/admin/config` returns the built-in list as `delta_extensions_default`.
- The object inspector says why an object is stored whole: compression is off for the bucket, the bucket does not try deltas for its type, or the delta was not small enough. For an admin, it links to the bucket's settings.

### Changed — An eligible object larger than `max_object_size` is stored whole

- A CopyObject, a replication or lifecycle copy, a `deltaglider_proxy s3` upload and a large PutObject to a delta-eligible key refused an object larger than `max_object_size` (`400 EntityTooLarge` or `TooLarge`), while a multipart upload of the same object stored it whole. Every path now stores such an object whole, up to `max_passthrough_object_size` (and 5 GiB for CopyObject). A single PutObject body is still limited to `max_object_size`, because the proxy holds it in memory to check its signature.

### Fixed — Interface and website

- The file browser's keyboard cursor had no visible style: the row styles named table rows, and the browser draws its list with `div` rows. The cursor row now has a ring, and hover and selection show again.
- The file browser's list is a grid for screen readers: rows and cells have their roles, the sorted column says so, and Tab reaches the cursor row. When a row has the focus, the focus follows the arrow keys.
- Enter on a focused button of the file browser presses the button. Before, with a cursor row, Enter opened that row instead.
- The **Change Admin Password** button had a contrast of 2.89:1 in the light theme, and the **Download** button of the inspector was white on mint in the dark theme. Both use the theme's primary button now, and a lint rule refuses a hand-picked accent fill on a button.
- The page no longer starts with `class="dark"` on `<html>` while the theme is light: the first paint sets `data-theme` with the same rule as the app.
- The docs index showed `//api/admin/` for `/_/api/admin/*`, and page descriptions dropped the `_` of names such as `config_sync_bucket`. A summary now keeps the text of code spans.
- The upload page no longer says that every file is compressed.

### Changed — A user name follows one rule

- A user name has 1 to 64 characters: letters, digits and `+ = , . @ _ -`, and it is not `.` or `..`. Create, clone and rename refuse another name with `400 invalid_request`, and the form shows the error on the field. Before, any name was accepted, for example `bad name with spaces!!`. An existing user keeps its name, and a rename to the same name still passes.
- A clone without a name is named `<name>-copy`, then `<name>-copy2`, and so on.
- When no IAM user exists, **Create user** asks before it continues. The first user switches sign-in from the bootstrap password to IAM users, and the bootstrap key becomes the user `legacy-admin`.

### Fixed — Interface, second pass

- A bucket edit that was waiting for **Review & apply** could open the review of another section with 0 changes. A hidden dirty bar kept its layout box and its buttons. A hidden bar is now hidden for the pointer, the keyboard and screen readers, and a review opens only for a section with changes.
- After an encryption change on one bucket, the next staged apply of another bucket sent a stale copy of the first bucket. The staged edits now rebase onto the server's new rows, bucket by bucket.
- With a rule drawer open, the dirty bar is in the drawer's footer. Before, the drawer covered a third of it.
- Field errors show on the field, with `aria-invalid` and `aria-describedby`, in the user, group, provider and backend forms. A secret input links its error too.
- The login page no longer scrolls at 900 px high. A wrong key or secret says so in one sentence; the request id is in the hover text.
- The reference baseline of a folder shows "Stored whole" and a neutral **Baseline** chip, not a green 0.0 % and a **Delta** chip.
- Small text gets a little more word spacing: at 12 px the UI font drew a space 2 px wide, so "2h 45m ago" read "2h45mago".
- Links use the brand colour and are underlined in running text. Tags and bucket chips reach 4.5:1 contrast in both themes.
- Public buckets show a globe in the browser sidebar. A bucket with a quota shows its usage against the quota in the header.
- On a phone, the object list shows the size under the name, the session and event tables hide minor columns, bucket rows show two chips and "+N", and the analytics hero stacks.
- The dashboard cards share one style and one grid. System logs expand a row on click. Unknown docs addresses and unknown admin pages show a clear message.
- Labels and buttons use sentence case, and the browser says "objects" for objects.

### Changed — Interface, third pass

- The upload page no longer uploads when you pick or drop files. The files go into a list that you can review, and **Upload N files to …** sends them. Before, the upload started before you could set the folder.
- **Remove rule…** of a replication or lifecycle rule is now a staged change like every other rule edit: **Review & apply** removes the rule, and **Keep this rule** or **Discard** undoes it. A new lifecycle rule starts enabled.
- Group names follow the same rule as user names, in the GUI and on the server (`400 invalid_request`). A duplicated group is named `<name>-copy`.
- A filesystem-backend LIST with `metadata=true` marks the reference baseline of a folder with `x-amz-meta-dg-baseline: true`, and the file browser shows it as **Baseline**. An S3-backend LIST does not send this fact yet.

### Fixed — Interface, third pass

- Creating a bucket with the name of an existing bucket said that the bucket was created. It now says that the name is taken.
- Durations, the bucket quota and the request rule tester check the value on the field and refuse to stage an invalid value. Before, `-5` and `abc` became a quota of 0, and an invalid rule opened a review that said both "Validation failed" and "No changes detected".
- Backend errors and YAML import errors are plain sentences. YAML import names the setting and the value that it got.
- Long object names are cut in the middle, so the end of the name (often the version) stays visible.
- A link to a bucket that does not exist says so, instead of opening another bucket.
- One focus ring for the whole interface. Toasts no longer cover the header. The theme switch repaints in one step.
- Pages show placeholders while data loads, instead of zeros.

### Changed — Interface, fourth pass

- One set of states on every page: a loading skeleton in the shape of the page, an empty state with one sentence and its action, and an error with a plain sentence, **Retry** and **Details**. A page never shows an error and an empty state together.
- Every error goes through one mapper, which turns S3 and admin API errors into a sentence that you can act on. Status codes, error codes and request ids are under **Details**.
- Fields check their value when you leave them and when you apply. Number fields keep what you type and say what is wrong, instead of changing the value in silence.
- The upload page tracks one state for each file. The final message is green only when every file arrived, failed files show a plain reason, and **Retry** shows only for errors that a retry can fix.
- The review dialog lists the changed fields with their old and new values. The raw change is under **Show the raw change**.
- After you apply a rule, its drawer closes and its row flashes once.
- Each list page has one primary "New …" button in the page header, for example **New bucket**, **New user** and **New rule**.
- Sizes use binary units everywhere (KiB, MiB, GiB), the same as the limits on the server.
- YAML import and export moved from the account menu to the **Configuration as YAML** card on the System page.
- Sessions are grouped by user, and each session has its own **Sign out** button.
- The breadcrumb always keeps the current folder visible. On a narrow screen, the folders in between become one "…" link.
- Charts use the brand colours, and an empty chart says that it waits for data.

### Changed — Interface, fifth pass

- The DeltaGlider wordmark is back in capitals with wide letter spacing on the login screen, in the header of the admin settings and the docs, and at the foot of the bucket list. One style draws it everywhere.
- Form labels are sentence case. Capitals stay only for the small group labels over lists and for the table headers.
- The admin sidebar entries are links, so you can open a page in a new tab with a middle click or Ctrl+click.
- The footer of the object list counts folders and objects ("2 folders and 10 objects") instead of "items".
- The permission presets are named **Read only** and **Full access (admin)**, and the rule fields are named **Where** and **Can do**. The admin API returns the new preset names.
- The help of a replication rule's **Enabled** switch is one sentence that names the **Run replication rules** switch.

### Fixed — Interface, fifth pass

- In a narrow column, such as the rule drawer, an empty band was between a field label and its input. The hidden YAML path wrapped to a second line there; it now stays on the label's line and is shortened.
- Monospace text, for example times and sizes, had the extra word spacing of the interface font ("10h  ago").
- The inspector of a baseline object said "Baseline" twice.
- The example values under a form field were smaller than 24 × 24 px, the minimum touch target of WCAG 2.2.
- The dashboard showed "0 B avg per entry" for an empty cache, and latencies without a space before the unit ("4.3ms").

### Changed — One error body for the admin API

- An admin API error now always has the JSON body `{"error": <code>, "message": <text>}`. Before, an error had one of four bodies: plain text, `{"error": <text>}`, `{"error": <code>, "message": <text>}`, or an empty body for a server error. The `error` field now holds a stable machine code (for example `not_found`, `conflict` or `invalid_request`), and the text is in `message`. The codes that clients already matched on, such as `iam_declarative`, `admin_session_required` and `invalid_path`, stay in `error`. A script that showed `error` as the reason must now show `message`. See [Errors](docs/product/reference/admin-api.md#errors).
- A server error never sends the text of the underlying failure. The body is `{"error": "internal", "message": …}` with a generic message, and the detail goes to the server log. Before, some endpoints sent database or storage error text.
- The config write endpoints keep their own bodies (`{success: false, error}`, `{ok: false, error}`, `{applied: false, error}`), and `error` still holds the text there.

## v2.0.20 — 2026-10-30

### Security — A proxy does not write to a bucket that another proxy encrypts with a key that it does not have

- Two proxies with separate configurations can store objects in one bucket of a backend. When one of them encrypts the bucket and the other does not have the key, the other proxy wrote its objects without encryption. The first proxy refused to read those objects, and the other proxy could not read the encrypted ones. The encryption witness did not help, because it works only between instances that share a `config_sync_bucket`.
- A proxy that encrypts a bucket now claims the bucket for its key with one small internal object (`.dg/facts/!!key-claim`), which it creates with a conditional write. Two proxies with different keys cannot both claim one bucket, also when both start on an empty bucket at the same moment. A key rotation moves the claim to the new key, and a bucket that stops encrypting loses its claim. Listings do not show the claim, and DeleteBucket removes it. On a backend without conditional writes (Backblaze B2), two proxies that start on an empty bucket at the same moment can both write a claim. The other proxy then finds the claim at its next read, up to 10 minutes later. After a key rotation, a proxy that has only the old key can keep writing for up to 10 minutes. See [What the claim does not stop](docs/product/reference/encryption.md#what-the-claim-does-not-stop).
- Every encrypted object also names the fingerprint of its key in its sealed metadata and in its listing token. A proxy records the fingerprint of each object that it reads but cannot open. Before the first write to a bucket, and then every 10 minutes, it also checks a sample of the bucket: one listing page, the listing tokens of that page, and a HEAD request for up to 8 objects. The sample finds the buckets that an earlier release encrypted, which have no claim.
- When the claim or an object names a key that the proxy does not have, every write to the bucket fails with `400 InvalidRequest`. The message names the fingerprint. Deletes still work. When you add the key to the configuration (also as `legacy_key`), the writes work at once. See [Buckets that another proxy encrypts](docs/product/reference/encryption.md#buckets-that-another-proxy-encrypts).

### Changed — Upgrade notes for the key check

- A bucket that holds objects of a key that the proxy no longer has (for example, a key that you removed from the configuration without a re-encrypt job) now refuses writes. Add the old key as `legacy_key`, or delete those objects.
- Each bucket that the proxy writes costs a few more requests: a read of the key claim every minute (a proxy that writes plaintext) or every 10 minutes (a proxy that encrypts), and a sample of the bucket every 10 minutes (on S3, two LIST requests and up to 8 HEAD requests).
- Keys under `.dg/facts/` are now refused for every client request, not only for uploads.
- When proxies that share a bucket rotate their key, add the new key as a read-only key on every proxy first. See [Rotate a key on proxies that share a bucket](docs/product/reference/encryption.md#rotate-a-key-on-proxies-that-share-a-bucket).

### Changed — A read of an object whose key the proxy does not have answers 400

- A GET or HEAD of an object that is encrypted with a key that the proxy does not have now fails with `400 InvalidRequest`, and the message names only the fingerprint label of the key (the log has the whole cause). Before this release, the answer was `500 InternalError` without a cause, which SDKs retry. S3 answers in the same way when a client reads an SSE-C object without its key.

## v2.0.19 — 2026-10-29

### Security — Dependency updates

- The TLS stack that the S3 client uses now has fixed versions of three dependencies: `rustls-webpki` 0.103.16 ([RUSTSEC-2026-0382](https://rustsec.org/advisories/RUSTSEC-2026-0382): certificate verification could accept distrusted intermediate certificates), `webpki-roots` 1.0.11 ([RUSTSEC-2026-0381](https://rustsec.org/advisories/RUSTSEC-2026-0381): distrusted emSign root certificates) and `ctutils` 0.4.6 ([RUSTSEC-2026-0385](https://rustsec.org/advisories/RUSTSEC-2026-0385): mask generation that was not constant-time). The Kubernetes operator gets the same updates.
- `tokio` is now version 1.54.1 (was 1.53.1), which fixes the unsound `AsyncFd::new` of [RUSTSEC-2026-0386](https://rustsec.org/advisories/RUSTSEC-2026-0386).

### Changed — The browser sidebar shows buckets in groups by backend, and you can make it wider

- When the buckets are on more than one backend, the sidebar of an admin session shows one group for each backend, in name order. Before this release, each bucket had a chip with its backend name, and the chip took space from the bucket name. Click the header of a group to collapse or expand it. The browser keeps the collapsed groups for the next visit. When a collapsed group holds the open bucket, its header shows in the accent colour. Sessions that are not admin sessions do not get backend data, so they show one list as before.
- The sidebar is 312 px wide by default (was 250 px), so that more bucket names show in full. To change the width, drag the right edge of the sidebar, or focus the edge and use the arrow keys (Shift makes the steps larger, Home and End go to the narrowest and the widest width). A double-click on the edge restores the default width. The width can be from 240 px to 640 px, and at most half of the window. The browser keeps the width for the next visit.

### Fixed — The jobs list shows a new rule while it runs

- After you apply a rule, resume it or click **Run now**, the jobs list asks for updates every 2 seconds for a period. That period was 30 seconds, but the scheduler checks for due rules only every 30 seconds by default, so the fast updates could stop just as the run started, and a short run then showed only its result. The period is now 60 seconds.

## v2.0.18 — 2026-10-18

### Security — Dependency updates

- The `zip` crate is now version 9 (was 2.4.2). Version 2.4.2 has three advisories about extraction to disk: [RUSTSEC-2026-0367](https://rustsec.org/advisories/RUSTSEC-2026-0367), [RUSTSEC-2026-0368](https://rustsec.org/advisories/RUSTSEC-2026-0368) and [RUSTSEC-2026-0369](https://rustsec.org/advisories/RUSTSEC-2026-0369). The proxy does not call `extract()`: the backup import reads each entry into memory. A backup entry whose name is not valid now gets a `400` response with `parse_zip`.
- The Kubernetes operator now uses `rustls` 0.23.46 (was 0.23.45), which fixes [RUSTSEC-2026-0346](https://rustsec.org/advisories/RUSTSEC-2026-0346) and [RUSTSEC-2026-0347](https://rustsec.org/advisories/RUSTSEC-2026-0347).

### Fixed — The admin password survives a restart when only the config file sets it

- The proxy removes the bootstrap password hash from the config file every time it saves the config, so that the file is not a store for the hash. A hash that only the config file set was therefore gone after the first save, and the next start generated a random password, so the admin sign-in failed. The proxy now also writes such a hash to its state file `.deltaglider_bootstrap_hash` at start. A hash that `DGP_BOOTSTRAP_PASSWORD_HASH` sets is not copied, because the variable sets it again at every start.

### Fixed — Adding the first named backend no longer hides the existing buckets

- On a proxy that ran on the single backend under `storage.backend`, adding the first named backend (for example `local-disk`, through **Storage → Backends** or `POST /_/api/admin/backends`) made the new backend the default. The proxy uses the single backend only while no named backends exist, so the buckets on it disappeared from ListBuckets and GET, although their files stayed on disk. Now the first named backend that you add turns the single backend into the named backend `default`, with its encryption, and `default` stays the default backend. The buckets stay visible in the running proxy, in the saved YAML and after a restart. A new backend becomes the default only when the request asks for it with `set_default: true`; in that case the old buckets also stay visible on `default`.
- `GET /_/api/admin/backends` now reports `default_backend: "default"` for a proxy on the single backend, so the panel marks that backend as the default.
- `POST /_/api/admin/users/:id/rotate-keys` accepted an access key ID that is empty, that contains whitespace, or that is not ASCII. A SigV4 request cannot carry such a key, so the user was locked out. The rotation now refuses such a key with `400`, as user creation already did.

### Fixed — The runs list tells runs apart, and says why lifecycle skipped objects

- On **Storage → Jobs**, the title of a rule run now includes its number ("expire-old-qa-reports #93"). Before this release, the runs of one rule all had the same title. A bulk delete is now titled with the first folder that it removes ("ror/e2e_reports/2026-09-25/ +2"), not with its bucket, so three deletes in one bucket no longer look like one job.
- A lifecycle run counted every object that it did not act on as "not due". This count also included the objects that the rule's include and exclude globs keep out, so a rule with `expire_after: 0s` reported thousands of objects as "not due". The meter and the run drawer now show two counts: "not due" for the objects that are not old enough yet, and "not matched" for the objects outside the globs. `GET /jobs` and `GET /jobs/runs` report them as `progress.not_due` and `progress.excluded`.
- The **Pause**, **Resume** and **Delete** actions of a rule or a job sent a `204 No Content` response that had a body. Behind a proxy that speaks HTTP/2 to the browser, such a response is a protocol error, so the browser reported a failure although the action took effect. These responses now have no body.

### Fixed — The browser and the proxy agree on errors, estimates and scan failures

- When a bucket that still held objects refused a delete, the sidebar read the count of multipart uploads in the refusal as "the bucket looks empty but has pending uploads" and offered to abort every upload. Those uploads could belong to other users. The sidebar now says that the bucket still holds objects and names one of them. When uploads are being completed at that moment, it asks you to try again in a few seconds. It never aborts uploads, because the proxy removes the uploads of a bucket with no objects when it deletes the bucket.
- A folder size scan that failed stored no result, so the browser waited 5 minutes and then reported "Timed out waiting for the size scan". The proxy now keeps the failure for about a minute, `GET /_/api/admin/usage` returns it in an `error` field, and the browser shows it at once. The quota check does not start the same failing scan again on every write while the failure is kept.
- A compression-health scan that failed was only logged. Every poll of the page then started a new full scan of the bucket, which was one scan every 3 seconds against a broken backend. The proxy now keeps the failure for about a minute and answers it with `status: "scan_failed"` and the error, without a new scan. The page shows the error, and its button starts a new scan. The `POST .../delta-efficiency/scan` response now includes `scanning: true`.
- The savings chip, the dashboard scan card and the bucket size pill ignored the `estimated` flag that the proxy sends when it does not know the original size of some objects. They now show "≈" and say that the numbers are estimated. After a **Refresh** that could not read some sizes, the size pill says that it kept the running total and shows what the scan counted.
- The browser showed the message of a `503` error only when it contained one of a few words, and otherwise it showed a hint about gateway limits. The proxy's own messages about its rate limit, concurrency cap, spool budget, codec slots, multipart limits and objects that changed during a read were hidden. The browser now shows the message of every S3 XML error that the proxy sends, and it keeps the gateway hint for responses that are not S3 errors, such as an HTML page from a reverse proxy.
- An admission `reject` rule answered with a plain-text body, which an S3 SDK cannot parse, so the client lost the operator's message. The response is now an S3 XML error with the same status and the message (or "Rejected by access rule '<name>'" when the rule has no message), and a `503` carries `Retry-After`.
- The object inspector reported every failed delete as "Failed to delete object". It now shows why the delete failed.
- With `DGP_CORS_PERMISSIVE=true`, a page on another origin could read only the write-fact headers. The browser hid `ETag`, so a multipart upload larger than 16 MiB failed with "Part 1 is missing ETag", and it also hid `Content-Range`, `x-amz-request-id`, `x-amz-version-id` and the `x-amz-meta-dg-*` headers. These headers are now exposed.
- The folder picker read only the first 100 entries of a folder, so it did not show the folders after them. It now reads every page of the listing.
- A move whose destination is its own source (two bucket names on one storage) reported the object as "kept in the source folder". The move response now has an `in_place` count, and the browser says that the object already was at the destination.

### Fixed — S3 responses without content, and form uploads with bad header fields

- A conditional GET or HEAD that answered `304 Not Modified` carried an XML error body, because the S3 framework writes one for every error. The response therefore had `Content-Length: 77`, and over HTTP/2 it had a DATA frame, which curl and nghttp2 reject as a protocol error. The S3 response layer now removes the content of every 1xx, 204 and 304 response and drops its `Content-Length`. The `ETag` and `Last-Modified` of the 304 stay.
- A browser form upload (`POST` with `multipart/form-data`) stored its `x-amz-meta-*` field names and its `Content-Type` field without a check. A name with a space, or a `Content-Type` with a line break, was accepted with 204, and then every GET and HEAD of the object failed with 500, because the proxy could not send these values back as response headers. Such a form upload is now refused with `400 InvalidArgument` before anything is stored, as a PutObject with the same values is.
- A `416 Range Not Satisfiable` now has `Content-Range: bytes */<length>`, so a client can retry with a range that fits. A plain ranged GET reads the range from the storage backend in one request, and the backend's refusal does not give the length. When the backend refuses the range, the proxy now reads the object's metadata once and answers the 416 from it.

### Fixed — The admin UI shows why the server refused a change

- The user, group, mapping-rule and job-banner endpoints answered a refused request (400, 404, 409) with an empty body, and the reason went only to the server log. The UI therefore showed a generic "Bad request" message. These refusals now carry their reason as `{"error": "<reason>"}` (for example "invalid permissions: …", "user name cannot start with '$'" or the regex error of a mapping rule), and the UI shows it. A name that another user or group already has now reads "the name is already in use (…)", not the raw SQLite text. A server error (5xx) still sends no detail, and the detail stays in the log. A unit test makes sure that no error shape sends an empty body for a 4xx.
- The server refuses a section or YAML validate or apply with a 400 or 422 status and a result body that holds the error, the warnings and the diff. The UI treated every non-2xx status as an exception, so it showed a short error message and dropped the warnings and the diff. The UI now reads that body and shows the refusal in the apply dialog, the YAML import dialog and the bucket encryption dialog.
- The server refuses a password change with a status such as 403 or 409 and a reason. The UI did not catch this response, so the spinner turned forever and the reason did not show. The UI now stops the spinner and shows the reason.
- When the database recovery key is wrong, the connect page now shows the server's sentence without the "failed (401)" prefix.
- A legacy JSON backup restore that the server refused showed only the status text, for example "Conflict". It now shows the reason of the refusal.
- After a backup restore, the dialog now names the users that the restore imported under a new name (because another user had their name) and the policy rules with a condition that the proxy cannot evaluate.

### Fixed — The full-IAM import preview of an unchanged export

The import preview counted every OAuth login binding in the YAML as a change, also the bindings that the database already held, so the preview of the instance's own export always said "will change" with no details. The preview now counts only the bindings that the import adds or changes, and it shows that count.

### Fixed — The mapping preview works in declarative IAM mode

The mapping-rule preview only reads the rules, but the server refused it with 403 in declarative mode, because it is a POST request. The preview now answers in declarative mode. **Sync Groups** writes group memberships to the database, so it stays refused in declarative mode, and the UI no longer shows the button in that mode.

## v2.0.17 — 2026-10-16

### Changed — Rules and runs have their own pages

The Jobs screen mixed two different things in one table. A replication or lifecycle rule is a definition that runs many times, and its row showed only its latest run. A bulk delete, re-encrypt, migrate or backfill job is one run. The two now live apart:

- **Storage → Replication** and **Storage → Lifecycle** list the rules. Each page has one editor and one unsaved-changes bar, and it shows the settings of its kind: the switch that runs the rules, and how often the scheduler checks them. A rule's **All runs →** link opens Jobs filtered to that rule.
- **Storage → Jobs** lists every run, newest first: the runs of the rules and the one-off jobs. The **Started by** column says how each run started: by the schedule, by **Run now**, from the file browser (with the user), or by an admin. Filters select active or failed runs, one kind, one bucket, or one rule. Runs that changed nothing are hidden unless you ask for them. A rule run opens a drawer with its counts and its failed objects.

An old link to a rule on the Jobs page opens the rule's page.

### Added — Clone a replication or lifecycle rule

The "⋯" menu of a rule, and of its drawer, has **Clone**. It copies the rule, with its unsaved edits, into a new draft named `<name>-copy` and opens it, so you can point the copy at other source or destination buckets before you apply it. While the copy acts on the same objects as another rule (replication: the same source, destination and filters; lifecycle: the same bucket, prefix, action and filters), the drawer says so.

### Added — One list of runs, and a limit on run history

`GET /_/api/admin/jobs/runs` lists the runs of every rule and every one-off job, newest first, with filters (`status`, `kind`, `rule`, `bucket`, `noop`) and a cursor. `GET /jobs/:id/failures?run_id=` reads the failures of one run of a rule. Run history no longer grows without limit: for each rule, runs that changed nothing are deleted after 30 days, and at most the newest 1,000 runs are kept; a one-off job is deleted 90 days after it ended.

### Fixed — The filter preview counts every object under the prefix

The preview of include and exclude globs classified the first 1,000 objects under the prefix. Keys sort by name, so a glob for names that sort late matched nothing in that sample: under `ror/builds/`, the first `-pre` build sorted at position 73,828 of 93,723, and `*-pre*` showed no match. The preview now counts every object under the prefix, up to 200,000, and lists at most 500 keys of each verdict. A listing is kept for two minutes, so editing a glob does not list the prefix again.

### Added — Remove a finished one-off job from the Jobs list

A finished delete, re-encrypt, migrate or backfill job had no action on the Jobs screen, so every bulk delete stayed in the list. The row's "⋯" menu now has **Delete** for a finished one-off (`POST /_/api/admin/jobs/maintenance:<n>/delete`). It removes the job and its failures from the list, and it changes no object. An active job answers `409`: cancel it first.

## v2.0.16 — 2026-10-16

### Added — A preview of a rule's include and exclude globs

Replication and lifecycle rules have a **Which objects** section in their editor, with the include and exclude globs. The globs were under "Advanced" before. Under each list, every glob shows how many objects of a sample it matches. A glob that matches nothing because the rule's prefix is missing in front of it (globs match the whole key from the bucket root) offers a button that adds the prefix. **Preview objects** opens a wide window with the sampled keys sorted by verdict, the glob that decided each one, and a box that tests one key. The preview reads the globs as you type. The server answers with the rules' own matcher (`POST /_/api/admin/jobs/filter-preview`), on the first 1,000 objects under the prefix.

### Fixed — The filters of a replication rule bound its deletes and Verify

With `replicate_deletes`, a rule deleted a destination object whose source was absent, even when the rule's exclude globs left that key out. An exclude meant to keep a destination's own folder therefore deleted it on the next run. The scheduled walk, the event-driven deletes and **Verify** now apply the filters to the source key of each destination object: the rule copies, deletes and reports only the keys inside its filters.

### Changed — A replication glob that does not compile is refused

A bad include or exclude glob was a warning, so the rule saved and then failed on every run. The proxy now refuses the config and names the rule and the glob, as it does for lifecycle rules. Replication, lifecycle and Slack notifications share one glob matcher.

### Changed — A bulk delete runs on the server

A delete from the file browser was a loop in the browser tab, so closing or reloading the tab stopped it, and the tab could run only one delete at a time. The browser now counts the selection and asks for confirmation as before, and then it starts a delete job on the proxy (`POST /_/api/admin/objects/delete-jobs`).

- **The delete goes on without the tab.** Closing the tab does not stop it, and a restart of the proxy resumes it from its cursor.
- **Several deletes run at once.** Delete jobs run in their own worker lane, four at a time, so deletes in buckets of different backends run in parallel. Several deletes can run on one bucket, and a long re-encryption does not hold them up.
- **The bucket stays writable.** A delete job does not gate the bucket: uploads keep working while it runs.
- **The bucket shows its deletes.** Each running delete has a line above the listing with its progress, who started it, and a Cancel button for an admin or for the user who started it. The listing reloads as the delete goes on. The Jobs page lists each delete as a job of the kind "Delete".

The job acts with the permissions of the user who started it, and the proxy checks them again for every page.

## v2.0.15 — 2026-10-15

### Changed — Encryption at rest, format v2 (issue #120)

Proxy-side encryption (`aes256-gcm-proxy`) writes one new format for every object: a delta reference, a delta, and an object stored as it is. The earlier formats `aes-256-gcm-v1` and `aes-256-gcm-chunked-v1` (body magic `DGE1`) are gone, with no reader and no migration, because no deployment used them. An object that an earlier release encrypted fails to read.

- **Per-object keys.** Each object gets a random 32-byte salt, and HKDF-SHA256 derives its content key, its metadata key and a key commitment from the site key and the salt. The body is a 76-byte header (`DGE2`, the key fingerprint, the salt, the key commitment) and AES-256-GCM frames of 64 KiB, with the frame index as the nonce and a final flag in the AAD. The stored size is exactly `76 + size + 16 × frames`. A range request reads only the frames that it needs, in one backend request.
- **Sealed metadata.** A `dg-sealed` value holds the size, the MD5 or multipart ETag, the SHA-256 of the content, a delta's reference SHA-256 and delta size, the creation time, and a digest of the content type and the client's user metadata (the original name, the tool, the note and the reference path stay in clear and are not covered). It is encrypted and bound to the real bucket, the folder, the kind and the name of the object. The backend no longer stores `dg-md5`, the multipart ETag, the SHA-256 values (an identity token `sealed:…` takes their place) or the size of a delta's object in clear. The stored marker stays `dg-encrypted: aes-256-gcm-chunked-v1` on purpose, so that an older release refuses the object instead of serving its ciphertext.
- **Fail closed.** In a bucket that encrypts, the proxy refuses (500, with a log line that names the cause) an object without a valid seal: an unknown marker, an edited seal, an unknown key, a body moved from another key or bucket, an edited content type or user metadata, a stripped marker on a `DGE` body. A plaintext object is refused too, unless the `encryption` block sets the new field `plaintext_reads: serve` (default `refuse`). Under `serve`, the re-encrypt job converts the plaintext history of a bucket that starts to encrypt. Folder markers always read. The refusal applies to reads only: a listing shows such an object with the facts it stores in clear, so one refused object does not fail the listing of its folder (or the re-encrypt job that pages through it), and an unconditional DELETE removes it.
- **Starting to encrypt.** A config write that makes an existing bucket (or the buckets of a backend) start to encrypt with `plaintext_reads: refuse` is refused (`422`), unless the block sets `serve` or the request confirms the subject with `X-DGP-Confirm-Plaintext-Refusal: <subject>` (`config apply --confirm-plaintext-refusal <subject>`). A bucket that does not exist yet is exempt. The admin UI sends `plaintext_reads: serve` when it turns on proxy-side AES for a bucket or a backend that did not encrypt, and its dialog says that the existing objects stay readable until the re-encrypt job converts them. While `serve` is set, the bucket card and the backend card show **Unencrypted objects are served**, with a **Refuse unencrypted objects** button. `GET /_/api/admin/buckets` (`effective_encryption.serves_plaintext`) and `GET /_/api/admin/backends` (the `encryption` summary's `serves_plaintext`) report it. The **Refuse unencrypted objects** button asks for confirmation first and shows the last re-encrypt result of each bucket it affects. A start from an edited file passes no gate; instead, the proxy samples the first 100 objects of each bucket that refuses plaintext in the background and logs a warning that names the first object it refuses.
- **Key ids.** A backend key without `key_id` gets the id `fp-<16 hex>` from the key's fingerprint; the backend name no longer takes part, so a rename changes nothing. Objects store only the fingerprint, not the id. One key can have only one id on a backend, and the proxy refuses a config that gives it two. Bucket keys still need an explicit `key_id`. The key check value of the encryption witness is now the fingerprint: after the upgrade of a cluster that encrypts, publish the witness once (`witness publish`).
- **Listing.** On an S3 backend, the size and the ETag of an encrypted object come from an encrypted `!!2` listing token. The older `!!1` listing facts are ignored on a backend that holds a key, because a backend writer can forge them.
- **Copies outside the proxy.** An encrypted object that the backend copies to another bucket name or key (rclone, a restore under another bucket name, a key moved by hand) no longer reads. A copy through the proxy (CopyObject, replication, migrate, lifecycle) writes new sealed metadata.
- **Memory of delta requests.** The reference of a large delta object is decrypted frame by frame into the spool directory. It was read into memory whole before, so a 2 GiB reference cost about 4 GiB of memory per delta request. A full GET of an encrypted object checks the stored size before the first byte, so a cut object fails with `500` instead of a broken body. The spool directory holds plaintext of encrypted objects while a request runs; the threat-model page says where to put it.
- **Rollout.** With encryption on several instances, stop all instances and start them together on this release. A new explanation page, "About the encryption threat model", lists what the format protects against an attacker who reads the backend, one who writes it, and a user with limited permissions.

### Fixed — Deleting a folder of more than 10,000 objects

The browser lists a selected folder before it deletes it. That listing stopped at 10,000 keys, so a delete of a bigger folder failed with "Folder … has more than 10,000 objects". The listing now reads the folder in pages of 10,000 (`GET /_/api/admin/objects/list` takes `start_after` and answers `next_start_after`), so a delete takes a folder of any size. Copy, move and ZIP keep their limit of 10,000 objects.

The delete is also clearer about what it does:

- **Delete** counts first. The bar says "Counting objects to delete… 12,346 found. Nothing is deleted yet." Cancel stops the count.
- The confirmation comes after the count and gives the exact number: "Delete 12,346 objects permanently?", with the selected folders and objects. It used to show only the number of selected rows.
- From 10,000 objects on, the confirmation says how the delete runs: from this browser tab, in batches, and Cancel stops it after the batch in flight. The button names the count ("Delete 12,346 objects").
- While it runs, the bar shows the percent and the time left ("Deleting 3,400 of 9,800 · 34% · about 2 min left").

### Fixed — DeleteBucket on a versioned backend bucket

A versioned backend bucket keeps the old versions and the delete markers of every deleted object. A Backblaze B2 bucket is always versioned. Clients of the proxy cannot see or delete these versions, so the backend refused DeleteBucket with `BucketNotEmpty`, and the proxy answered `500 InternalError`.

- When the bucket has no current object, DeleteBucket now deletes its old versions and then its delete markers, and deletes the bucket. It deletes at most 100 listing pages of each.
- A `BucketNotEmpty` from the backend is now `409 BucketNotEmpty`, not a 500.

### Security — Delta facts only for readers of the whole folder (issue #120)

A delta is encoded against the reference of its folder, and that reference can hold another user's data. The storage facts of an object therefore tell how similar it is to the other objects in its folder: the storage type, the stored size and the reference SHA-256. The proxy now gives these facts only to a principal that may read every object in the folder (an unconditioned Allow on reads whose pattern covers the folder, and no Deny on reads inside it), and to every caller in open-access mode. A reader without credentials (a public prefix or a presigned URL) gets none of them. The rule applies to the write-response headers (`x-amz-storage-type`, `x-deltaglider-stored-size`, `x-deltaglider-ref-sha256`, `x-deltaglider-baseline`), to the delta keys of a `HeadObject` or `GetObject` response (`x-amz-meta-dg-note`, `x-amz-meta-dg-delta-size`, `x-amz-meta-dg-ref-sha256` and the other delta keys), to the debug headers, and to each entry of a `metadata=true` LIST. Before, a write-only principal got the write facts, and a principal that could read or list only some keys of a folder got the delta facts of every key that it could see.

## v2.0.14 — 2026-10-15

### Fixed — DeleteBucket right after an upload

On an S3 backend, a PUT writes its listing-facts marker in the background. A DeleteBucket sent right after the PUT could run before that write: S3 then answered `BucketNotEmpty`, and a single-disk MinIO brought the deleted bucket back. DeleteBucket now waits (up to 30 s) until the bucket has no marker write queued or in flight.

### Changed — The admin UI for backends and buckets

- **Storage → Backends**: each backend card has three bands. The header shows the icon, the name with its status pills (**Default**, the connection health) and its kind, the **Test connection** and **Create bucket here** buttons, and the **⋯** menu. Below it, the endpoint, region, access key id (or the path) and the bucket count are a labelled list, so a long endpoint no longer wraps beside the buttons. The encryption row says which buckets take the backend's setting ("Applies to 2 buckets · 1 bucket has its own setting"). The card follows its own width: below 720 px the buttons take their own row, and the **⋯** menu stays in the corner.
- **Create bucket** has a second button for admins, **Create and open settings**: it creates the bucket, then opens its settings card on the Buckets page.
- The browser sidebar: a bucket's **⋯** menu has **Edit settings** (admins only), which opens the bucket's card on the Buckets page (`/_/admin/storage/buckets?bucket=<name>`). A padlock marks a bucket whose new writes are encrypted; its hover text says how. A short backend chip ("b2") no longer sits in a wide frame.
- **Storage → Buckets**: **Create bucket** sits in the page header, not under the list, where it looked like the save button of an open bucket card.

## v2.0.13 — 2026-10-14

### Added — A bucket can have its own encryption (issue #116)
### Added — The admin UI shows the encryption witness

On several instances, the **System** page has an **Encryption witness** card. It shows the state of this instance (agree, mismatch, unknown or unavailable) and each bucket whose encryption on this instance differs from the shared one, with both encryptions and the instance that published the shared one. **Publish this instance's setting** (per bucket, or **Publish all**) calls `POST /_/api/admin/encryption-witness/publish`; a plaintext setting asks for the downgrade confirmation first. On **Storage → Buckets**, a bucket that this instance refuses to write carries the warning **Writes refused on this instance: encryption differs from the cluster.**, with a link to the card. A single instance shows neither.

### Changed — The encryption witness never takes over an entry by itself

A bucket policy (`storage.buckets.<name>`) can now carry an `encryption` block with the same schema as a backend's: `aes256-gcm-proxy` with the bucket's own key, `sse-kms` or `sse-s3` on an S3 backend, or `none`. The writes to that bucket use the block; the other buckets on the same backend keep the backend's encryption. Before, encryption was a backend setting only, and a second key on one disk needed a second backend definition.

- Each backend keeps one encrypting layer with a keyring: the keys of the backend and of every bucket on it. A read picks the key by the key id that the object carries, so a bucket still reads the objects and delta references that it wrote under the backend key before it got its own key.
- Native SSE is chosen per request: one S3 client per backend sets the SSE headers of each PutObject, CreateMultipartUpload, CopyObject, UploadPartCopy, folder marker and listing-facts object from the bucket that it writes to. A bucket that encrypts in the proxy gets no SSE headers (never encrypted twice), `mode: none` on a bucket means plaintext also on an SSE backend, and a server-side copy takes the destination's headers. The KMS permissions that the backend's credentials need are in the encryption reference.
- Rules (the start, `config lint` and an apply refuse a violation): an explicit `key_id` (and `legacy_key_id`); an explicit `backend:` when `storage.backends` is used; a native mode only on an S3 backend; two names of one stored bucket (an alias) agree; one key id names one key everywhere. The key comes from the YAML file or any `${env:NAME}` reference.
- An apply that changes a bucket's encryption answers with a warning that names the re-encrypt job for that bucket. An apply that removes the key that a bucket writes with is refused: set `mode: none` first (the old key stays as `legacy_key`), run the re-encrypt job, then remove the block. Each bucket is judged on its own block and its backend's keys. The removal of a bucket's legacy key needs the confirmation of its id (`X-DGP-Confirm-Key-Removal`, or `config apply --confirm-key-removal`), after `GET /_/api/admin/backends/<backend>/legacy-key-usage?bucket=<bucket>`.
- The migrate job carries the bucket's block to the target backend and verifies the at-rest form of every copy. A replication rule from an encrypted bucket into a plaintext one gives a `config lint` warning.
- Bucket keys are redacted from `GET /config`, the section GET and the export, survive a round trip through the admin UI, and ride in the backup's `secrets.json` (`bucket_encryption`).
- A run that started before an apply (a replication or lifecycle run, a multipart upload) writes with the bucket encryption of that apply from then on.
- With `config_sync_bucket` set, the encryption witness keeps the instances in agreement (next entry).

### Added — Per-bucket encryption in the admin UI

The bucket list and the bucket card now show and change a bucket's own encryption (issue #116, P2).

- `GET /_/api/admin/buckets` reports `effective_encryption` for each bucket: the mode, the key id, the legacy key id, and whether it comes from the bucket's own block (`source: bucket`) or from its backend (`source: backend`). The server computes it with the one resolver that the engine and the jobs use; the admin UI no longer resolves a bucket's encryption itself, and a source test refuses a client-side copy. `GET /_/api/admin/backends` lists, per backend, the modes that a bucket's own block accepts.
- The bucket card has an **Encryption** group between Public access and Placement: **Inherit — <backend>: <mode>**, **Encrypt with a bucket key**, native **SSE-KMS** / **SSE-S3** on an S3 backend, and **Off for this bucket** (plaintext; the bucket key stays as a decrypt-only legacy key). The key is generated in the browser or pasted, shown once with Copy, a key-file download and the YAML / environment snippet, and confirmed by typing its last 6 characters. The key id is explicit (`<bucket>-<yyyy>-<mm>` suggested). An environment-sourced key shows read-only with a **from env** badge. **Rotate key**, the per-bucket legacy-key check, and **Clear legacy key** (with `X-DGP-Confirm-Key-Removal`) work per bucket. A change that makes new writes plaintext is confirmed and sends `X-DGP-Confirm-Encryption-Downgrade: <bucket>`.
- The collapsed row names where the encryption comes from: **Encrypted · from hetzner-fsn1** or **Encrypted · bucket key db-archive-2026-10**.
- **Create bucket** asks for the encryption (the server's answer is the default: "Same as backend (<mode>)", or the settings that the name already has). `POST /_/api/admin/buckets` takes the bucket's `encryption` block, and the route, the block and the create are one config write: an existing name is refused before any change, and a failed create takes everything back. "Off" asks before it sends the downgrade confirmation. `GET /_/api/admin/buckets/<bucket>/encryption-preview?backend=<b>` answers what a new bucket would get.
- The keys of a bucket that does not exist on its storage leave without a key-removal confirmation (no object can use them): the rollback of a failed create, and **Remove these settings…** for settings with a key whose bucket was never created.
- The re-encrypt proposals, the Jobs picker and the migrate dialog decide per bucket: after a backend change, only the buckets whose effective encryption changed are preselected; a bucket's own key that moves with a migration needs no plaintext acknowledgement.
- **Reset to defaults** keeps a bucket's own encryption block and its backend, and says so. The Backends card shows "Encryption: Default for N buckets · M buckets override".
- The key dialog no longer says that DeltaGlider does not back up the key: a full backup carries a key that is in the config file, not a key that an environment variable supplies.
- New how-to: [How to encrypt one bucket on a shared backend](docs/product/how-to/encrypt-one-bucket-on-a-shared-backend.md).

### Added — The encryption witness keeps several instances in agreement

With `config_sync_bucket` set, the YAML is still per instance, so two instances could write one bucket in two forms. The instances now keep a witness in the sync bucket, and an instance that disagrees refuses writes instead.

- `_dgp/encryption/intent.json` holds, for each stored bucket (backend + real bucket name; `*` = the backend's buckets with no entry of their own), the shared encryption: mode, key id, and for a proxy key a key check value (the first 8 bytes of HMAC-SHA256(key, "dgp-witness-kcv-v1")). It never holds key material.
- Each instance adds, create-only, every bucket that it encrypts: its bucket blocks, the buckets it names that inherit an encrypting backend, and each encrypting backend's `*`. Plaintext and a missing key are never added.
- An instance whose encryption of a bucket differs from the shared entry (a bucket with no entry of its own is compared with its backend's `*`) refuses writes to it with `503 SlowDown` that names the mismatch and the command that publishes; reads and other buckets keep working. Replication and lifecycle runs that write into such a bucket stop as `deferred` (cursor kept), and maintenance jobs wait, instead of failing object after object.
- An entry changes only in three ways: the first instance that encrypts a bucket adds it; a config apply that CHANGES a bucket's encryption publishes it (a downgrade needs its confirmation; an apply with the confirmation also publishes a confirmed plaintext bucket whose config did not change); or the operator runs the new `deltaglider_proxy witness publish <bucket|backend:name|route:default>...` (`POST /_/api/admin/encryption-witness/publish`, audited as `bucket_encryption_witness_publish`; plaintext needs `--confirm-encryption-downgrade`). No instance takes over an entry by itself. A publish that fails during an apply is retried at each check; the rollback of a failed change puts back what that change published.
- Every write of the encrypting layer checks the witness first, also a folder marker and a metadata rewrite.
- A verdict holds two polls (`DGP_ENCRYPTION_WITNESS_POLL_SECS`, default 30), counted from the start of the check that made it; then the witnessed buckets refuse writes until a check succeeds. Each instance saves the last shared manifest next to its config DB (`encryption-witness.json`, mode 0600, no key material), and at start it refuses writes to the buckets it encrypts, its bucket blocks and every bucket in that saved manifest until the first check succeeds. A missing sync bucket counts as a failed check, not as an empty manifest. An instance that cannot build its client for the sync bucket reports `unavailable` and keeps those buckets refused.
- `/_/ready` shows `encryption_witness.status` only (`agree`, `mismatch`, `unknown`, `unavailable`); a mismatch keeps the instance ready. The details are in `GET /_/api/admin/encryption-witness` (admin session).

**Upgrade notes:**

- Upgrade every instance before you add a bucket `encryption` block while `config_sync_bucket` is set: an older release ignores the witness.
- This also changes clusters that use BACKEND-level encryption only, because each encrypting backend's `*` is witnessed. A backend key or mode changed by editing the file or an environment variable and restarting the instances is not published: after the restart, every instance with the new key refuses all writes to that backend until you run `deltaglider_proxy witness publish backend:<name>` once (or make the change with a config apply instead). An instance that starts while the sync bucket does not answer refuses writes to every encrypting backend until its first check succeeds. See [How to upgrade](docs/product/how-to/upgrade.md) and [How to run multiple instances](docs/product/how-to/run-multiple-instances.md).

### Added — Audit entries for a bucket's encryption

Every change of a bucket's write encryption writes one audit entry per subject: `bucket_encryption_set`, `bucket_encryption_cleared` or `bucket_encryption_key_rotated`. The target names the mode and the key id before and after the change, never key material. The config transition writes them, so every write path does: a config apply, a section PUT, a field PATCH, the backend endpoints, a backup restore, and the flip of a migrate (user `background`). A backend change writes one entry for `backend:<name>` and one for each named bucket that inherits it.

### Changed — A change that makes a bucket store plaintext needs a confirmation

A config write that makes a bucket store new objects in plaintext where it encrypted them before (`mode: none`, a removed block on a plaintext backend, a move to a plaintext backend, the backend's own `mode: none`, or a new `default_backend` that stores plaintext) is refused unless the request carries `X-DGP-Confirm-Encryption-Downgrade: <subject>`: the bucket name, `backend:<name>` for a backend's own change, or `route:default` for the buckets that the config does not name. `config apply` has the new flag `--confirm-encryption-downgrade`. The migrate start runs the same gate. A start from an edited file is not gated. **Upgrade note:** a script that sets `mode: none` must now send the confirmation.

### Changed — A malformed `kms_key_id` stops the start

`kms_key_id` must now be a KMS key ARN or alias ARN, an alias name (`alias/<name>`), a key id (UUID) or a multi-Region key id (`mrk-...`), on a backend and on a bucket. An empty or other value was accepted before and failed every write with an S3 error; now the start, `config lint` and an apply refuse it. **Upgrade note:** on MinIO, a bare key name (`my-key`) is refused; write it as `arn:aws:kms:my-key`, which MinIO accepts.

### Fixed — An unknown field in a backend or an encryption block is a load error

`storage.backend.encryption:` (the singleton's encryption is `storage.backend_encryption`) and any other unknown field in a backend definition or an `encryption` block were dropped without a word, so a backend meant to encrypt stored plaintext. They now stop the start, fail `config lint` and refuse an apply, and the error names the field. A section PUT that changes the `mode` of an encryption block (or the `type` of `storage.backend`) replaces the block, so the old mode's fields do not stay behind. **Upgrade note:** a config with such a field no longer starts; run `config lint` with the new binary first.

### Fixed — An unknown bucket policy field is refused, not ignored

A bucket policy (`storage.buckets.<name>`) accepted any field and dropped the
ones that it did not know: `config lint` reported `ok`, and the proxy ran
without the setting. A misspelled field (for example `quota_byte`) therefore
did nothing, and a field that a newer release adds (per-bucket `encryption`,
which ships in this release) would be lost after a downgrade to an older
release, so the bucket could store plaintext.
Now an unknown bucket field stops the start, makes `config lint` exit with
code `4`, and refuses an apply, and each error names the field. **Upgrade
note:** a config with a misspelled bucket field, which this release's
predecessors accepted, no longer starts. Run `config lint` with the new
binary before you upgrade. Every documented field, and the `public: true`
shorthand, loads as before.

### Fixed — `key: null` on a proxy-encrypted backend no longer drops the key

A section update or a YAML apply that set `key: null` on a backend that
stayed in `aes256-gcm-proxy` mode removed the key without keeping it
anywhere. A key change or a mode change moves the previous key into
`legacy_key`, but this case was missed, so every object written under the
key became unreadable. Now `key: null` is handled like any other key change:
the previous key moves into `legacy_key` with the key id that the objects
carry, or the apply is refused while `legacy_key` holds a different key. The
admin GUI never sent `key: null`, so only API and YAML users were affected.

### Fixed — A proxy-encrypted backend with no key refuses writes instead of storing plaintext

A backend in `aes256-gcm-proxy` mode with no key (for example, because the
`DGP_BACKEND_<NAME>_ENCRYPTION_KEY` env var was not set after a restart)
logged a warning and then stored every new object as plaintext. The operator
asked for encryption, so this was a silent downgrade. Now the proxy refuses
every write to such a backend with an error (`500 InternalError` to the
client; the log names the backend and the env var), and it never stores
plaintext there. Reads keep working, so the objects already stored stay
available while you fix the key. A config apply (GUI, section PUT, YAML
apply) that would leave a backend in this state is refused with an error that
names the backend and the env var. A running config that is already in this
state does not block other applies. The proxy still starts with such a
config, and `config lint` still only warns, because the key of a valid
config often comes from an env var that lint does not see.

### Fixed — A filtered LIST no longer reveals hidden key names

A user who may see only some keys of a bucket, through an `Allow` on the
whole bucket with `Deny` exceptions, could learn the names of keys that the
policy hides. The client chooses where a LIST starts (`start-after`, a
continuation token, or a V1 `marker`), and the answer depended on the hidden
keys after that point in two ways. First, the scan read backend pages of
`max-keys + 1` keys, so with `max-keys=1` the request failed with "use a
narrower prefix" after only 100 hidden keys, and a search over `start-after`
found the hidden key where the error started. Second, a page with one visible
entry was served short, so the number of keys on a page told how many hidden
keys followed `start-after`. Now the scan reads backend pages of 1000 keys
whatever `max-keys` is, and a filtered page is exact: it holds `max-keys`
visible entries whenever that many exist. When a request uses up
`advanced.filtered_list_max_engine_pages` (about 50,000 hidden keys with the
default), it no longer fails: it returns the visible entries that it found
(possibly none) as a truncated page with a sealed continuation token (`dg2.`,
also the V1 `NextMarker`). The token holds the scan position, encrypted and
authenticated with a key derived from the config DB key, so the client cannot
read or change it, and every instance that shares `DGP_CONFIG_DB_KEY` opens
it. A changed or foreign token gets `400 InvalidArgument`. Tokens of the
previous release (`dg1.`) still work. A full filtered page now costs one more
backend page than before (2,500 visible keys: 6 backend LIST requests instead
of 4), because the proxy must find one more visible entry to know that the
page is truncated. The remaining leak, for runs of more than about 50,000
hidden keys in a row, is described in the IAM permissions reference. The
file browser's folder listing reads pages of 1000 keys too, and goes on from
its scan position, so it no longer reads a backend page twice.
### Fixed — The listener limits can be set: `DGP_HEADER_READ_TIMEOUT_SECS` and `DGP_MAX_CONNECTIONS`

The listener limits were fixed values. Two environment variables now set
them: `DGP_HEADER_READ_TIMEOUT_SECS` is the time that a client has to send
the head of a request, and also the idle limit of a keep-alive connection
(default 30 seconds). `DGP_MAX_CONNECTIONS` is the most client connections
that are open at the same time (default 4 × `DGP_MAX_CONCURRENT_REQUESTS`,
at least 4096). The proxy reads both at startup. The defaults do not
change.

### Fixed — A negative multipart list argument gets `400 InvalidArgument`

A `ListParts` request with a negative `max-parts` got a page of one part,
and one with a negative `part-number-marker` got an empty page. A
`ListMultipartUploads` request with a negative `max-uploads` got a page of
one upload. S3 and MinIO refuse such a request, so the proxy now answers
`400 InvalidArgument`, as it does for a negative `max-keys`.

### Fixed — DeleteBucket deletes a bucket that lists empty

A delete that stopped before its last step can leave a delta baseline
(`reference.bin`) in a folder after all the objects in the folder are
gone. A client cannot see or delete this file. On an S3 backend, a
`DeleteBucket` request for such a bucket got `409 BucketNotEmpty`, but the
bucket listed empty. Now the proxy deletes each such baseline before it
deletes the bucket. It holds the folder's lock and checks again that no
object uses the baseline, so an upload in progress keeps its baseline, and
the request gets `BucketNotEmpty`. For the same reason, the filesystem
backend no longer deletes a baseline on its own when it deletes a bucket.

### Fixed — The Jobs editor no longer mixes up two rules with the same name

The Jobs screen found a rule in the editor by its name. When you typed the
name of a new rule through the name of a rule that already existed
("nightly" on the way to "nightly-eu"), the drawer moved onto the existing
rule, the next keys renamed that rule, and **Review & apply** swapped the
two definitions. A draft whose name you cleared disappeared from the table
and left an empty drawer. Each rule in the editor now has an identity of
its own that the browser keeps and never sends to the proxy. The drawer,
the table and **Remove draft** use it. A draft with an empty name shows as
"(unnamed)". A rename shows as a removed rule and a draft, because the
proxy deletes the old rule and creates the new one, and after the apply
the drawer follows the rule to its new name. The cached result of a
replication rule's **Verify** tab is dropped when the rule is deleted,
renamed or changed, so a new rule with the same name does not show it.

### Fixed — One toast when a lifecycle Run now ends

A lifecycle **Run now** showed two toasts when the run ended: one from the
Jobs screen and one from the confirmation dialog. The dialog compared the
browser clock with the start time that the proxy recorded, so with a clock
difference its toast did not show at all. The Jobs screen now shows one
toast. It waits for the job row to settle, which compares only times from
the proxy, and then reads the run record, so the toast names what the run
did, for example "finished: deleted 80".

### Fixed — The object browser shows an upload on a later page at once

After an upload, a delete or a copy, the object browser lists the whole
folder again. When the 60-second refresh started during that listing, it
replaced it. The refresh lists the first page only and keeps the later
pages from before, so an object that sorted onto a later page did not show
until the next full reload. A refresh no longer starts while a full listing
is in progress. Also, a refresh that a hidden browser tab skipped now runs
as soon as the tab shows again.

### Fixed — The object inspector shows the new object after an overwrite

The inspector read the object's headers once, when it opened. When the
object was overwritten under the same key, the inspector kept the stored
size, the storage type and the headers of the old object. It now reads the
headers again when the listing shows a new ETag for the object.
### Fixed — A negative `max-keys` gets `400 InvalidArgument`

A `ListObjects` or `ListObjectsV2` request with a negative `max-keys` got an
empty `200` page with `IsTruncated=false`. That page told the client that the
listing was complete. S3 refuses such a request, so the proxy now answers
`400 InvalidArgument`, with the same message as S3.

### Fixed — A filtered LIST pages past more than 50 visible prefixes

A user whose policy allows many key prefixes gets a LIST that reads each of
those prefixes. On every page after the first, the proxy also sent one
backend request for each prefix that an earlier page already finished, and
each such request used one unit of the scan limit
(`advanced.filtered_list_max_engine_pages`, default 50). So a user with more
than about 50 visible prefixes got `400 InvalidRequest` in the middle of the
listing, and the folder listing of the file browser failed the same way. The
proxy now skips a prefix that sorts completely before the continuation
token, with no request, and skips a folder entry that the user cannot see
before it checks the limit.
### Fixed — The event log documents what a crash can lose, and shows it

The docs said that a crash of the process loses "the last few milliseconds"
of object events. The real bound is the queue in front of the outbox
writer: when the jobs DB is slower than the write traffic, the queue grows
up to 65,536 appends, and a crash loses all of them. The new gauge
`deltaglider_outbox_queued_events` shows how many events are in the queue
now. The objects themselves are never lost, only their events.

### Fixed — The listener closes a connection that does not send its request head

Neither listener (plain HTTP nor HTTPS) had a time limit on the request
head, because hyper applies its header read timeout only with a timer, and
none was set. A client that sent half a request and then nothing kept its
connection open for as long as it liked (measured: 95 s and counting), and
nothing capped the number of open connections, so such clients could use up
the file descriptors of the process. The request concurrency cap
(`DGP_MAX_CONCURRENT_REQUESTS`) does not help here, because it counts only
complete requests. A client now has 30 seconds to send each request head;
the same limit closes a keep-alive connection that is idle for 30 seconds.
The listener keeps at most four connections per request slot open, and at
least 4096; a connection above that is closed at once, before the TLS
handshake, and `deltaglider_connections_refused_total` counts it.

### Fixed — A release that reads first leaves an expired lock in place

On a coordination bucket that does not enforce `If-Match` on DELETE, an
instance reads its lock (or lease) before it releases it, and deletes it
when the owner is its own. It deleted an expired lock of its own too. A
peer can take over an expired lock between that read and the delete, and
the delete, which the bucket does not make conditional, then removed the
peer's live lock, so two instances held it. The release now deletes only a
lock that is its own and still live.

### Fixed — A lock write whose response was lost no longer blocks the deltaspace

A multi-instance proxy takes a lock object in the coordination bucket
before it writes a delta, and a lease object before it runs a replication
rule. When the PUT of that object landed but its response was lost, the S3
client sent the PUT again, and the retry failed (412) against the
instance's own write. The instance then read a live lock that it did not
recognise as its own, so every delta write to that deltaspace failed on
every instance until the lock expired (120 s), and the replication rule
waited for the lease to expire (300 s). A renew of the lock that met the
same lost response reported the lock as lost, so a write that held the
lock failed. An instance now recognises its own live lock by its owner
token (unique to each hold, so two instances never match), and a renew
that fails reads the lock once to see whether it is still its own. An
acquire that fails also removes a lock that it may have written.
### Fixed — Fewer bucket checks during a backend outage

When the check of a bucket failed (a `503` or a timeout from the backend),
every request that waited for that check sent its own check afterwards, and
a HeadBucket with multi-backend routing sent a second one to the same
failing backend. Now all waiting requests share the one answer, the error
included. A request that the client cancelled during the check no longer
leaves an entry in memory.

### Fixed — CreateBucket with several backends checks where the bucket lives

With several storage backends, CreateBucket for a bucket without a route
used the remembered location of the bucket for 30 seconds, and a
remembered "no backend has it" for 5 seconds. A bucket that another
instance created on another backend in that time got a second bucket of the
same name on the default backend, which hid the objects of the first one.
CreateBucket now always asks the backends.

### Fixed — Replication facts and copies follow the backend of an unrouted bucket

With several storage backends, replication, parity checks and copies
judged a bucket without a route by the default backend, while its requests
went to the backend where the bucket was found. With a filesystem default
and the bucket on S3, replication trusted listing facts that S3 does not
carry. They now judge the backend where the bucket was found, and take the
safe choice while that backend is not known yet.

### Fixed — A Refresh during writes no longer holds a bucket over its quota

The quota check trusts the usage counter of a bucket once a full scan has
stamped it. A Refresh that ran while clients wrote to the bucket stamped
the counter too, but a write that the scan listed and that also arrived as
a write counted twice, so the bucket could stay over its quota with no
further scan. Now only a scan during which the bucket did not change
stamps the counter. A busy Refresh still shows its numbers, marked as not
reconciled; refresh again when the bucket is quiet.
### Fixed — A GET serves the ETag of the bytes it sends

A GET often needs two requests to the backend: one that reads the
object's metadata and one that reads its bytes. When a write replaced the
object between the two requests, the response could carry the ETag and
the size of the old version and the bytes of the new one. This happened
in three places: a plain GET whose first guess of the stored form was
wrong, a conditional GET (`If-Match`, `If-None-Match`, `If-Modified-Since`,
`If-Unmodified-Since`), and a ranged GET with a condition or `If-Range`. A
download that resumed with `If-Range` could so join two versions into one
file. Now the metadata that a GET serves comes from the response that
carries the bytes. A conditional GET judges its conditions again when that
version differs from the one that its first read saw, so an `If-Match` on
the old ETag answers 412. A ranged GET whose object changed between the
two requests answers 503 SlowDown, and clients retry it.

### Fixed — A ranged read of an encrypted backend never mixes two versions

A range read on a backend with an encryption key can need two requests:
the first one reads the object's format, and the second one reads the
bytes. When a write replaced the object between the two requests, a
plaintext object that was replaced by an encrypted one was served as
ciphertext under the old ETag. Now the second request must find the same
version as the first, or the read answers 503 SlowDown, and clients retry
it.

### Fixed — Ranged reads from stores that send no Content-Length

Some S3-compatible stores send the body of a GET in chunks, with no
`Content-Length` header. The proxy read the missing header as a length of
0. A ranged GET then answered a wrong `Content-Range`, a ranged GET of an
encrypted backend failed with InternalError, a suffix range loaded the
whole object, and a GET of an object that was not written through the
proxy answered `Content-Length: 0`. Now the proxy takes the length of a
ranged body from its `Content-Range` header. When a response names no
size at all, the proxy asks for it with one HEAD request.

### Fixed — A copy during a re-encryption no longer serves ciphertext

A server-side copy checks that its source did not change after the copy
read it. The check compared the content and the creation time, but not the
encryption of the stored bytes. A re-encryption job rewrites an object in
place with the same content and the same creation time. So a copy that ran
between the two steps, for example a replication run from a bucket that a
re-encryption job rewrote, copied the encrypted bytes without their
encryption markers, and the destination served the ciphertext as the
object. After a key rotation, the same copy made the destination
unreadable. The check now also compares the encryption markers. A copy of
a source that changed fails, and its retry reads the source again.

### Fixed — A background copy honours a destination with compression off

A replication, lifecycle or migration copy of a delta-stored object shipped
the stored delta and seeded a `reference.bin`, also into a bucket with
`compression: false`. Tools that read that bucket without the proxy found
`.delta` files. The copy now ships the delta only when the destination
would store the object as a delta itself, as the client CopyObject already
did. A migration also stores the objects as its source bucket does: its
staging route takes the `compression` and `max_delta_ratio` of the source
bucket. Before, a migration of a bucket with compression off stored its
files as deltas.

### Fixed — A cancel of a waiting migration deletes the copies it made

A migration waits, with the status `queued`, while its backend is unhealthy
or after a transient error, and a graceful stop hands it back the same way.
A cancel then marked it `cancelled` at once, as if it had never run. The
cancel did not delete the copies that the job had made on the destination,
and the staging route stayed until the next boot. Now a cancel of a
migration that already ran turns it `cancelling`, and the worker runs the
same unwind as for a cancel of a running migration.

### Changed — A run that the proxy stopped reads "deferred"

A replication run that a maintenance job or a failed backend health check
stopped ended with the status `paused`, although nobody paused the rule,
and the next run waited a full interval (a day on a daily rule). A
lifecycle run that a maintenance job stopped ended `succeeded`, although it
did not finish its scan. Both now end `deferred`, keep their cursor, and
are due again about a minute later; the scheduler runs them when the gate
is clear. The Jobs screen shows "deferred · continues shortly". A
replication pass that ran out of its page budget (raw status `stopped`)
also reads `deferred` instead of `cancelled`, because it continues from its
cursor a minute later.

### Fixed — A settled rule row says what its last run did

A rule row showed counts only while its run went on; afterwards it said
only "succeeded". It now keeps the counts of its last run ("14 copied · 1
deleted · 3 already in sync · 2 failed"), its failure count and its last
error. A replication rule row also says when its last live copy landed and
how many objects the live copies copied, deleted and failed on. A run that
a pause stopped reads "stopped · resumes where it left off" instead of
"cancelled", because it kept its position. In the drawer, each run says
when it finished, and each replication failure says whether a run or a
live copy hit it. On a phone, the job cards are denser, so the screen
shows more than one job at a time.

### Fixed — The Buckets page shows a bucket as busy only while writes are refused

The busy chip on the Buckets page, the busy banner of the object browser
and its Upload button now follow `writes_blocked`, the state of the write
gate that `GET /_/api/admin/jobs/bucket/:bucket` reports. Before, the chip
said "busy" for the whole life of the job, also while a cancelled migration
had already opened the bucket again. The Cancel button on the Buckets page
now asks for confirmation, because a migration that is cancelled before the
switch deletes the copies it made.

### Fixed — The run-now confirmation shows the count that the run acts on

The confirmation of a lifecycle run-now could name a count from a preview
that the proxy had computed up to a minute earlier, or that the GUI had
kept for five minutes. A confirmation said "delete 46", and the run deleted
80. When the preview at hand is older than 10 seconds, the confirmation now
asks the proxy for a new walk of the scope, and the run button stays off
until the walk ends. The dialog says when the proxy scanned the scope and
how long ago, and **Refresh preview** always asks for a new walk. When the
run ends, a message says what it did ("finished: deleted 80").

### Changed — The lifecycle preview and editor say more

The preview now says "copy to" or "move to" for a transition, with the
destination key, instead of "move to" for both. It says how many of the
skipped objects are not old enough yet and how many a glob keeps out, it
shows the creation date of each object, and it shows the space that the
objects use on the backend when that differs from their size. The Jobs
screen has a field for `tick_interval` next to the lifecycle switch, a row
says why the scheduler did not run a due rule, and a running lifecycle run
has **Kill**. The review step names the time of the first run of a new
rule. The rule editor marks an invalid include or exclude glob under the
field, with the name of the rule, and its help says that the age of an
object that was written without the proxy comes from its modification
time.

### Fixed — Pause stops a running lifecycle run, and Kill is new

Before, **Pause** on a lifecycle rule only set a flag that the scheduler
reads before it starts a run. A run that was already in progress went on
to its end, and the Jobs page showed "paused" while the run still deleted
objects. Now a pause also stops the run in progress at the next object.
The run keeps its cursor and ends with the status `paused`. When you
resume the rule, the scheduler continues the run at its next check. The
new **Kill** action (`POST /_/api/admin/jobs/lifecycle:<name>/kill`) stops
a run in progress in the same way, but drops the cursor, so the next run
starts from the top. The run ends with the status `cancelled`. Like a
replication kill, it reaches only the run on the instance that you send
the request to.

### Fixed — A lifecycle run shows its progress while it runs

The Jobs row of a lifecycle rule showed zeros until the run ended, because
the run wrote its counters only at the end. A run now publishes its
counters after each object. `GET /_/api/admin/jobs` gives them in
`progress` (`processed`, `skipped`, `failed`, `bytes` and `deleted`) and in
`detail.live`. The running entry of `GET /jobs/lifecycle:<name>/runs` shows
the same live counters.

### Fixed — A lifecycle transition reports the bytes that it archived

A transition inside one backend is a server-side copy, which sends no byte
through the proxy. The run reported the bytes that went through the
proxy, so such a run, its Jobs row and the lifetime total all said 0 B.
A run now reports the logical (uncompressed) size of every object that it
deleted, moved or copied.

### Added — A lifecycle run says what it did with each object

A lifecycle run entry now has `objects_deleted`, `objects_moved` (the
source was deleted after the copy), `objects_copied` (the source was kept),
`objects_excluded` (an include or exclude glob keeps the object out of the
rule) and `objects_not_due` (the object is not old enough yet). The preview
response has the same fields, and also `stored_bytes_affected`, which is
the space that the affected objects use on the backend. A delta is much
smaller than the object that it stores, so this number can be much smaller
than `bytes_affected`. Every preview object has a `stored_size` field for
the same reason.

### Changed — A new lifecycle rule first runs one tick after you apply it

A new enabled rule ran at the next scheduler tick after you applied it, so
it could delete objects less than a minute later, without a warning. Now
the proxy schedules the first run of a new enabled rule one
`tick_interval` after it first sees the rule (the apply, or the boot). The
`next_due_at` field of the Jobs row says when. Use that time to open the
Preview tab and see what the rule will do. A rule that you enable again
after it ran before keeps its old schedule.

### Fixed — The lifecycle scheduler checks for due rules every 30 seconds

The scheduler slept a whole `tick_interval` between two checks. After a
boot, the first check came one tick late. A run-now moves the next due
time of the rule, and a due time that fell just after a check waited for
the next tick, so the next run could come up to two ticks late. The
scheduler now checks every 30 seconds (or every tick, if the tick is
shorter), so a rule runs at most 30 seconds after it is due. The tick
still sets how often each rule runs.

### Added — The Jobs row says why a due lifecycle rule did not run

When a maintenance job gates a bucket of a due rule, or the health check
closed one of its backends, the scheduler does not run the rule. Before,
only a log line said so. The Jobs row now has `detail.deferred`, for
example "bucket 'releases' has an active maintenance job; the rule runs
when it ends". The proxy logs the deferral once, not at every check.

### Fixed — A failed lifecycle row says why

A lifecycle row with the status `failed` had no `last_error`. The row now
has the last failure of the latest run in `last_error`, and the number of
failures of that run in `failed_total`. A failed transition copy
names the destination bucket and key. `GET /jobs/lifecycle:<name>/failures`
has a `total` field: the number of failures that the proxy keeps for the
rule, of which the response lists the most recent. A run whose first 20
writes all fail now stops with an error that says so, instead of trying
the same write on every object of the scope.
### Fixed — The Jobs screen shows the runs that the proxy starts on its own

After **Review & apply** or **Resume**, the scheduler starts the run of a
rule less than a second later. The list went back to its 60-second refresh
at once, so a short run was never seen running, and the drawer's Runs tab
said "No runs yet" while the run had already finished. Now the list reads
every 2 seconds after **Review & apply**, **Resume**, **Run now** and
**Cancel**, until the run that follows is seen and finishes. With nothing
running, it reads every 10 seconds instead of every 60, so a job that another
tab or the scheduler starts shows up within 10 seconds. The Runs and
Failures tabs read again whenever a run starts or finishes.

### Fixed — The Jobs screen says what a job is doing, in the words of its kind

A queued or cancelling job read "running · 0 copied…". A rule that was
paused during a run read "paused" while the run went on. Every kind used
the words of replication, so a backfill read "4,003 copied → straight copy"
and a lifecycle run that deleted 8,000 objects read "8,000 copied". Now
`queued` reads "waiting to start" and `cancelling` reads "cancelling". A
paused rule in the middle of a run reads "running · pauses after this run".
Each kind has its own words: replication copies and deletes, lifecycle
deletes, moves or copies, backfill stamps, re-encrypt re-encrypts, and a
migration names its phase. The meter also counts the objects that a run
deleted and the objects that it skipped. Rule rows show live progress, the
failure count and the last error, and a finished one-off keeps its counts.
The **Last run** column shows when the last run finished, how long a run in
progress has run, and when a scheduled rule runs next. Relative times now
move between refreshes. Runs show how long they took and how much data they
wrote. The Failures tab says how many failures the proxy recorded in total,
folds repeated errors, and wraps long errors.

### Fixed — Cancel of a one-off job asks first, and the drawer shows the job

Cancel was a bare icon on the row, and a migration that is cancelled before
the switch deletes every copy that it made. Cancel now sits in the row's
"⋯" menu and in the drawer, and it asks for confirmation that says what the
cancel deletes. The Definition tab of a one-off now shows its parameters
(for a migration: source and target backend, destination mode, and the fate
of the source copy), its counts, the data it wrote and how long it ran. A
link to a one-off that the list no longer carries opened as "Lifecycle ·
3 [draft]"; the new request `GET /_/api/admin/jobs/:id` reads one job by id,
and the drawer uses it.

### Fixed — The object browser lets you upload while a migration is cancelled

When a migration is cancelled before the switch, the proxy opens the bucket
for writes at once. The busy banner still said that uploads were
unavailable and hid the Upload button for about 30 seconds. The banner now
says that uploads and deletes work, and the Upload button returns. The
banner names the phase of a migration, and it comes back after an expired
session without a reload.

### Fixed — Unsaved rule edits block only their own rule

**Run now** and **Preview** waited while any rule of the same kind had
unsaved edits. Now they wait only on the rule that has them, and that rule
shows an **edited** tag. A draft row shows its bucket. The review dialog
names the rule and the field that changed, instead of two copies of the
whole rule list, and each of two queued dialogs says "Step 1 of 2". Escape
in a bucket field of the job drawer closes the suggestions only, not the
drawer, and the unsaved-changes bar no longer covers the last fields of the
drawer.
### Fixed — The Verify tab keeps the operator informed

The Verify tab now names the step of a running audit and counts the objects
of that step. Its rate decays when the count stands still, and after 30
seconds it says "no progress for N s". A re-audit keeps the previous verdict
on the screen, dimmed, instead of hiding it. An audit that did not finish
says so above the last complete result: "cancelled", or "failed" with the
error of the server. The audit buttons are off while a run of the rule is in
progress, and a note says why, where a click used to fail with a raw 409.
When an audit could not read some objects, the headline no longer says
"(scanned portion)" next to a body that says that the whole mirror was
listed. The panel lists those objects with the error of their last read,
and it suggests `DGP_PARITY_HEAD_CONCURRENCY` only when the backend
throttled the reads. An empty Differences table no longer shows.

### Fixed — Turning on delete replication asks first

The switch for delete replication in the rule editor had no name for a
screen reader, and one click turned it on. It now has a name and a visible
state, and turning it on asks for confirmation, because the rule then
deletes every object on the destination that is not on the source.

### Fixed — The progress of a replication audit counts objects

The progress of a parity audit counted listed entries of both sides plus
metadata reads, so a mirror of 4,000 objects showed "10,327 of 16,000" and
then "All 4000 objects". The audit now reports a `phase`
(`listing_source`, `listing_destination`, `reading`, `comparing`), and
each phase counts objects against its own total. A listing phase starts
from the object count of the previous audit, as an estimate. The `reading`
phase counts an object that it reads on both sides once. While an audit
runs, `GET …/verify` returns the previous result as `previous_outcome` (and
`previous_scanned_at`), so the screen can keep the last verdict in view.
Each object that an audit could not read now keeps the error of its last
read (`unresolved_keys[].error`), so the cause (a timeout, a throttle) is
visible. The verdict sentence writes counts with thousands separators and
agrees in number ("1 object", "3 objects", not "3 object(s)").

### Fixed — Pause stops a replication run that is in progress

A pause stopped only the runs that the scheduler started. A run that
**Run now** started went on copying, while the row already said "paused".
Now a pause stops any run of the rule at the end of the object that it
copies. A rule that is already paused when **Run now** starts its run still
runs once. The run that a pause stopped has the status `paused`, and no
longer `cancelled`, which stays the status of a kill. Resume used to drop
the position of that run, so the next run listed the whole source again.
The next run now continues from that position. When it finishes, the rule
is due again at once, and that full pass copies the objects that changed
during the pause.

### Fixed — A replication rule's row shows the progress of its run

The row of a replication rule in `GET /_/api/admin/jobs` always reported
zero progress and no error, so the Jobs screen could not show how far a
run was or why it failed. The row now carries the counters of the newest
run (copied, already in sync, failed, bytes, deleted), which the run writes
while it runs. It also has `failed_total` and `last_error` for the failures
of that run, and `started_at` and `finished_at`. Events copy objects between
runs, and before, such a copy changed nothing on the row. The row now has
`detail.events` (objects that events copied and deleted, and events that
failed, since the proxy started) and `detail.last_event_applied_at`.

### Fixed — Runs report the size of what they copied

A replication run counted the bytes that went through the proxy. A copy on
one backend is server-side, so the run reported 0 B for objects that it did
copy, and a delta that the destination stores as it is counted only its
delta size. Runs, rows and the lifetime counter now count the logical size
of each copied object. The saved egress stays its own counter.

### Fixed — The failures of event-driven replication no longer flood the ring

The event-driven path tries a failing object again on every drain, and it
wrote one failure row per attempt. One object could push every other failure
out of the ring. It now keeps one row per object, with the newest error, and
the message says that the event path made it. `GET …/failures` of a
replication rule now also returns `total`, the number of failures that the
ring keeps, and each failure has `trigger` (`run` or `event`).

### Fixed — Maintenance jobs show their progress, and refuse a bad start at once

A migrate row had no percent for the whole job, and a re-encrypt or backfill
row had none until the job reached the end of the bucket, unless a usage scan
had counted the bucket before. These jobs now count the objects with a second
listing that runs next to their work, so the bar becomes determinate when the
count ends. A migrate shows its copy as 0 to 49 percent and its verify phase
as 50 to 98 percent. A re-encrypt or backfill job now saves its progress, and
checks for a cancel, every 20 objects instead of once per 1,000-object page,
so a page of large objects no longer hides its progress for minutes. A
completed one-off row no longer reports the phase it ended in, and the run
entry of a one-off job counts its failed objects as scanned.

A migrate to a non-empty destination now fails at the start request with
`409 Conflict`, which the dialog shows, instead of a job that fails a moment
later. A migrate to a backend that the health check marks as unavailable is
refused the same way. A migrate to a backend with wrong credentials said
"Bucket not found", because the proxy read every `403` on a bucket request as
a hidden missing bucket. A refused `CreateBucket`, and a `403` whose error
code names the credentials, now read as access denied.

The `503 SlowDown` of a gated bucket now names the job that holds it (a
re-encryption, a migration, or a metadata backfill); before, it always said
"re-encryption or migration". `GET /_/api/admin/jobs/bucket/:bucket` now has
a `writes_blocked` field that follows the write gate, which a cancelled migrate
releases before its row settles. `GET /_/api/admin/jobs` now lists the 200
newest one-off jobs instead of 50, and its `older_oneoffs` field counts the
ones that it leaves out. The failures of a one-off job now carry a `total`.

### Fixed — The migrate, re-encrypt and backfill dialogs say what a job will do

The migrate dialog now shows the health and the encryption mode of every
target backend. It does not offer a backend that is unavailable, and it asks
for a confirmation before it moves a bucket from an encrypting backend to a
plaintext one, because the objects are then stored unencrypted. The
re-encrypt dialog of **Jobs → New job** said "Encrypt existing objects" also
after a key rotation, and it offered every bucket. It now lists only the
buckets on a backend with something to rewrite, with the backend and its
encryption, and a search box. The backfill dialog has a search box and the
backend of each bucket, and after a partial start it keeps only the buckets
that did not start selected. The Buckets page labelled every bucket without
an explicit route with the default backend, also when the bucket lives on
another backend. The legacy-key usage check now asks for up to 50,000
objects.

### Fixed — A draft job can be removed on its own

A rule that you add with "New job" stays a draft until you apply it. A draft
row had no actions, so the only way to remove it was Discard, which also
dropped every other unsaved edit. The "⋯" menu of a draft row, and of the
draft's drawer, now has "Remove draft". It asks for confirmation, removes
only that rule, and keeps your other unsaved edits.

### Added — A lifecycle preview says when the next object becomes due

A preview that matched no object said only "0 of 12,148 scanned objects
would be affected", so a rule that already deleted every old object looked
broken. The preview response now has a `next_due_at` field. It is the
earliest time at which a scanned object that the rule does not match now
will match: the creation time of the object plus `expire_after`. The proxy
reads these times from the metadata that the walk already has, so the
field costs no extra request. The Preview tab now says "Nothing to do now.
The first object becomes due on <date> (in ~13 h)." When some objects
match, the tab also says when the next of the others becomes due. The line
"Computed at" is now "Scanned 12,148 objects at <time>", which makes clear
that the proxy walked the scope at that time.

### Added — A lifecycle preview shows its progress while it runs

A preview walks the whole scope of the rule, which can take a while on a
large prefix. Before, **Refresh preview** showed only a spinner until the
walk ended, so a running walk could not be told apart from a stuck one.
The walk now publishes its counters after each listing page, and the new
request `GET /_/api/admin/jobs/lifecycle:<name>/preview` reads them without
starting a walk. While a preview request waits, the Preview tab and the
Run-now dialog read these counters every second and show "Scanning… 4,210
objects so far."

## v2.0.12 — 2026-10-13

### Added — Re-check only the objects that a replication audit could not read

On an S3 backend, a replication Verify audit sends a HEAD request for many
objects. When the backend throttles, some of these requests can keep failing,
and the audit reports that N objects couldn't be read. Before, the only
remedy was a full audit again, which lists and reads the whole mirror. The
audit now keeps the names of up to 1,000 of these objects, and the Verify tab
shows a **Re-check these N objects** button. The re-check reads only those
objects on both sides and adds the result to the last audit, so the verdict
can become "Verified in sync" in seconds. Objects that fail again stay in the
list. The admin API form is `POST /_/api/admin/jobs/:id/verify?scope=unresolved`.

## v2.0.11 — 2026-10-13

### Changed — An SSO login that no mapping rule matches is refused

The first login of an account through an OAuth/OIDC provider created an IAM
user, even when no group mapping rule matched the account. So any account at
the provider (for a Google provider, any Google account) could sign in and
get a user row with no permissions. The proxy now refuses such a first login
with an "Access Denied" page and creates no user. An account that is already
linked to a user still signs in. To keep the old behaviour, set
`provision_unmapped: true` in the provider's `extra_config`.

### Fixed — A read during a write that changes the stored form no longer answers 404

An object is stored either as a delta or as a plain object. A write that
switches between the two stores the new form first and then deletes the
old one. A GET or HEAD reads both forms with two requests and takes no
lock, so a switch between those two requests made the object look absent,
and the read answered 404 for a live object. When a read finds no object
while a write of the same key runs on the node, it now reads again, at
most twice. A read of a missing key with no write in flight sends no extra
request.

### Fixed — Google sign-in asks which account to use

The proxy sent Google no `prompt` parameter, so Google signed in with the
browser's current account and never showed its account chooser. A browser
with a personal and a work account could sign in with the wrong one. A
Google provider now sends `prompt=select_account`. The provider's
`extra_config.prompt` sets another value, or none with an empty string.

## v2.0.10 — 2026-10-13

### Fixed — Deltas without an MD5 get listing facts, so listings stop sending HEAD requests for them

Deltas that an older toolchain wrote carry no `dg-md5` field. The proxy could
not store durable listing facts for such a delta, so every listing missed
them and every lifecycle scan sent a HEAD request for each one, again and
again. On a production bucket this came to more than 160,000 HEAD requests in
two hours. Such a delta now gets its facts after one HEAD request. A listing
then shows the same ETag and size as a HEAD request of the object: the empty
ETag (`""`) and the original size. Before, a listing showed the ETag and size
of the stored delta, which are not the ETag and size of the object.

### Fixed — A lifecycle preview after a restart sends no HEAD request for unchanged objects

A lifecycle scan needs the creation time of each delta and delta-eligible
object, which only a HEAD request returns. The proxy kept those answers in
memory only, so the first preview or run after a restart or a configuration
change sent one HEAD request per object again. The answers are now kept in
the node-local jobs database, matched on the object's stored ETag, size and
LastModified, so an object that changed is still read again.

### Fixed — Listing facts converge faster

A write of listing facts waited behind the cleanup of deleted objects, which
can take minutes on a slow backend. Writes and cleanups now run separately.
A listing that sends its own HEAD requests no longer starts a second
background HEAD request for the same objects: a lifecycle preview of 40
deltas sent 80 HEAD requests and now sends at most 44. On a backend with an
encryption key, a plain object stored before the key existed no longer counts
as a facts miss on every listing.

### Fixed — "Refresh preview" computes a new lifecycle preview

The proxy keeps a finished lifecycle preview for a minute, so that the
Preview tab and the Run-now confirmation share one walk of the rule's
objects. "Refresh preview" got that kept preview back, so it seemed to do
nothing, and the time it showed was when the browser received the answer.
Now "Refresh preview" asks for a new walk, the preview shows the time when
the proxy computed it, and the button is disabled while a walk runs.

### Fixed — One "Run now" for the differences of a replication check

In the Verify tab of a replication rule, every difference that a run of the
rule fixes had its own "Run now" button. Each one runs the whole rule, so a
click on one of them showed every button as busy. The Differences table now
has one "Run now", which says how many of the shown differences a run fixes.

## v2.0.9 — 2026-10-13

### Changed — A jobs database that no key opens stops the start

This release keeps job state in `deltaglider_jobs.db`, which uses the same
key as the config database. When no configured key opens that file, for
example because `DGP_CONFIG_DB_KEY_PREVIOUS` was removed before the file was
re-encrypted, the proxy now stops at start and keeps the file unchanged. It
does not start with an empty jobs database, because that database also holds
the write gates of running migrations, and an empty one would open a
half-migrated bucket to client writes. Set the previous key again, start the
proxy once so that it re-encrypts the file, and then remove the key.

### Changed — The coordination bucket probe also tests conditional DELETE

The startup probe of the coordination bucket now also sends a DELETE request
with a wrong `If-Match` value to its own probe object. A backend that refuses
that request with 412 lets a node release its locks with one DELETE request.
On a backend that ignores the condition, a node reads a lock before it deletes
it, so a node whose lock expired never deletes a lock that another node took
over.

### Security — Dependency updates for QUIC and YAML parsing

The proxy now uses `quinn-proto` 0.11.19, which fixes five advisories
(RUSTSEC-2026-0338 to RUSTSEC-2026-0342). The proxy and the Kubernetes
operator no longer use `serde_yaml`, whose YAML parser `unsafe-libyaml` is
unmaintained (RUSTSEC-2024-0449). They now use `serde_norway`, the maintained
fork of the same library, so configuration files parse the same way. The
operator moves to `kube` 4 for the same reason.

### Fixed — A failing bucket lookup no longer makes requests wait in turn

When a bucket has no route in the configuration, the proxy finds its backend
with a HeadBucket request, and the requests that arrive meanwhile wait for
that one lookup. When the lookup failed, for example because the backend
timed out, each waiting request then sent its own lookup, one after the
other, so the last request waited for many timeouts. Now every waiting request
gets the answer of the one lookup, also when it is an error. CreateBucket now
always checks where a bucket lives, and no longer uses a remembered answer
that can be up to two and a half minutes old.

### Fixed — A response on a reused connection no longer waits about 40 ms

The proxy did not turn off Nagle's algorithm on its connections, on HTTP and
on HTTPS. A response is written as a header and then a body, and Nagle's
algorithm held the body back until the client acknowledged the header. Clients
delay that acknowledgement by about 40 ms, so most requests on a reused
(keep-alive) connection, which is what the AWS SDKs use, took at least 40 ms.
Ten GET requests on one connection took 412 ms and now take about 31 ms.

### Changed — Uploads of plain files into one folder run in parallel

The proxy held a lock on the whole folder for every upload, also for files
that it stores as they are (images, video and other files that never become
deltas). Uploads into one folder therefore ran one at a time: 16 parallel
clients reached about 140 to 210 requests per second, against about 1,100
across many folders. Now such an upload holds only a lock on its own object,
and uploads that the proxy stores as deltas keep the folder lock, because
they share the folder's reference. Uploads of plain files into one folder
now reach about 1,000 to 1,300 requests per second. Every write of an object,
from clients, replication, lifecycle, migration and maintenance jobs, now
takes that object's lock, so two writes of one key never remove each other's
stored form.

### Changed — The synced config database holds IAM only

With `config_sync_bucket`, every IAM change uploads the encrypted config
database to the sync bucket, and every other node downloads it. That file
also held each node's own job state: the event outbox, the replication parity
rows (one per object, per side, per rule), run histories, failure lists and
maintenance jobs. On a large mirror it grew to hundreds of megabytes, all of
it uploaded for each IAM change. Now job state lives in a second encrypted
file next to the config database, `deltaglider_jobs.db`, which the proxy never
syncs. It uses the same key, and a key rotation re-encrypts both files. In a
test with 10,000 parity rows and 10,000 outbox rows, the synced file shrank
from 6.9 MB to 262 KB. The first start of this release moves the job rows
once; a start that a crash interrupts finishes the move on the next start.
Nodes of this release and of the previous release still merge IAM changes
with each other, so a rolling upgrade works. A downgrade keeps IAM but loses
the job history. `/_/ready` also checks the jobs database.

### Changed — Less CPU and disk work per request

- A signed PUT hashes its body once instead of three times. The S3 layer
  already checks the body against the signed `x-amz-content-sha256` header,
  and the proxy now reuses that checked hash for the object's checksum when
  the request shape proves that the check ran. Large bodies are hashed on a
  blocking thread, not on the threads that serve requests.
- Large delta uploads into one folder share one verified download of the
  folder's reference, and an upload that created the reference keeps its own
  body as that shared copy. A reference whose checksum does not match now
  fails the upload with an error instead of being used to encode the delta.
- A delta GET decodes against one shared reference file on disk instead of
  writing the reference to a new temporary file for every request.
- A ranged GET of an encrypted object sends no separate metadata HEAD request;
  a range at the start of the object (`bytes=0-`) costs 2 requests instead of 4.
- Each request shares the signed-in user's principal instead of copying it and
  its permissions, and the permissions of each user are prepared once when the
  user list is loaded. A permission check without conditions now takes about
  0.15 µs instead of 14 to 32 µs.
- On the filesystem backend, a PUT makes about 37 system calls instead of 76,
  and a GET 23 instead of 31.

### Changed — Copies move far fewer bytes through the proxy

- A CopyObject of an object that the proxy stores as a delta now copies the
  stored delta. Before, the proxy downloaded the folder's reference, rebuilt the
  whole object with xdelta3 and compressed it again. A copy into the same
  folder now sends 7 requests instead of 12, runs no xdelta3, and moves only
  the small delta.
- A CopyObject of an object that is stored as it is, on one storage backend,
  is now a server-side copy: the bytes do not pass through the proxy. Admin
  bulk copy and move, replication, lifecycle transitions and bucket migration
  use the same server-side copy when the source and the destination are on
  one backend and use the same encryption key. A re-encrypt job still rewrites
  the bytes, because its purpose is a new encryption key.
- An UploadPartCopy from a delta object rebuilds the object once for all of
  its parts, not once per part.
- Every copy checks the object it wrote with one HEAD request of that stored
  form. A migrate copy now sends 5 requests per object instead of 10.
- An admin bulk copy now gives the copy the time of the copy as its creation
  time, as a CopyObject request does. Before, a bulk copy kept the creation
  time of the source.

### Added — Write responses carry the storage facts of the object

PutObject, CompleteMultipartUpload, CopyObject and a browser form upload now
answer with the storage facts of the object that they wrote:
`x-amz-storage-type` (how the proxy stores the object),
`x-deltaglider-stored-size` (the size on the storage backend),
`x-deltaglider-ref-sha256` (for a delta, the checksum of the folder's
reference) and `x-deltaglider-baseline: created` (when this write created the
folder's reference). A HEAD request already gave the same facts to every
signed reader. A request from an anonymous reader or through a presigned URL
gets none of these headers. `DGP_DEBUG_HEADERS` no longer controls them; it
still controls the debug headers of GET, HEAD and LIST responses. A browser
app under `cors_permissive` can read them, because they are in the CORS list of
exposed headers.

### Changed — The file browser sends far fewer requests

- The file table takes the storage type and the stored size of each file from
  the listing (`metadata=true`). Before, it sent one HEAD request per visible
  file, 100 for a page of 100 files, and again after each return to a folder.
- The object inspector shows the storage facts from the listing at once and
  sends one HEAD request for the full header view, not two.
- An upload reads the storage facts from the write response. Before, each
  finished file sent a HEAD request, and the first file of a folder also
  sent a LIST request.
- A delete in the inspector removes the row from the table without listing the
  folder again.
- The automatic refresh every 60 seconds lists only the first page of a large
  folder. The status bar shows when the later pages were listed; the Refresh
  button and navigation list all pages again.
- The savings chip remembers the totals of sub-folders from its walk of a
  folder, so opening a sub-folder within 5 minutes sends no request to the
  storage. A copy, move or delete in the browser clears the remembered totals
  of the folders that it changed.
- The analytics dashboard loads the usage of all buckets with one request
  (`GET /_/api/admin/usage/buckets`), the bucket list loads the bucket origins
  once, and the live log view closes its stream while its tab is hidden.

### Changed — Maintenance jobs and quota checks send fewer requests

- A re-encrypt, metadata backfill or migrate job sends one HEAD request per
  object instead of two. The job's listing already shows in which form the
  proxy stores each key, and the job's write gate keeps that true until the
  read.
- A re-encrypt or migrate job gives the object's metadata that it already read
  to the copy, instead of reading it again twice. A re-encrypt that rewrites
  an object sends 5 requests instead of 11; a migrate copy sends 7 instead
  of 10.
- A metadata backfill sends 4 requests per object instead of 6, and 3 on a
  backend that has no object ACLs. It also no longer rewrites an object that
  changed after the job read it: the rewrite is conditional on the object's
  ETag, and the job records such an object as failed.
- A re-encrypt or backfill job lists the bucket once instead of two or three
  times. It shows an exact total at once only when the bucket's usage counter
  is known; otherwise the total appears when the walk ends.
- A bucket with a quota needs one full scan to trust its usage counter.
  Before, the quota check scanned the whole bucket every 5 minutes until an
  operator pressed Refresh on the bucket's usage.
- An idle proxy checks the maintenance job queue every 30 seconds instead of
  every 3. A new job still starts at once, and a job that a restart left in
  the queue resumes at once.

### Changed — Downloads send fewer requests

- A plain GET (no `Range` and no conditional headers) reads the object's
  metadata and its bytes with one request. Before, the proxy sent HEAD
  requests for both stored forms of the key and then a GET: two round trips.
  When the proxy already has the object's metadata in memory, a GET now costs
  one request instead of three. When the first request finds the object in the
  form that the proxy expects, the ETag and the body of the answer come from
  the same stored version, also when another node overwrites the object at the
  same moment. When it does not (for example, a file type that the proxy
  usually stores as a delta is stored as a plain object), the proxy sends a
  HEAD request and then a GET, as before.
- A delta GET that loads its reference into memory sends one GET request
  instead of a GET and a HEAD. A large delta GET takes the size of the
  reference from the download itself, without a HEAD request.
- A ranged GET of an object that is not stored as a delta sends the ranged
  read and the check for a delta form at the same time: one round trip instead
  of two.
- Requests that arrive at the same time for a bucket whose backend location is
  not known yet send one bucket check instead of one each. When the remembered
  location is older than 30 seconds, the proxy uses it and refreshes it in the
  background, so the request does not wait for the check.

### Changed — Uploads send fewer requests and copy their body less

- An overwrite of an object in the same stored form no longer sends a DELETE
  request for the other form. The read before the write already showed that
  the other form does not exist. An overwrite of a plain object now sends 3
  requests instead of 4.
- A PUT, HEAD or DELETE of a folder marker (a key that ends in `/`) sends one
  request fewer, because a folder marker is never stored as a delta.
- With a coordination bucket, a delta upload reads the metadata of
  `reference.bin` once instead of twice.
- A PUT keeps one copy of its body in memory, from the request to the storage
  write. Before, the body was copied up to three times, and once more for each
  retry to an S3 backend.
- A large upload hashes its body while it writes the body to the spool disk,
  instead of reading the spool file back afterwards.

### Changed — `metadata=true` lists storage facts only, with no HEAD request

The proxy accepts the non-standard ListObjectsV2 parameter `metadata=true`. It
sent one HEAD request for every delta and every file type that can become a
delta, to list the metadata that HeadObject returns. Now each listed object
carries only its storage facts: `x-amz-meta-dg-note` (how the proxy stores the
object), and `x-amz-meta-dg-delta-size` for a delta. The proxy takes these facts
from the listing itself, so it sends no HEAD request for them. The user metadata
and the content type of an object are no longer listed; a HeadObject request
returns them. Before, objects of other file types never had them in the list
either. The file browser will use this listing instead of one HEAD request per
row.

### Changed — Faster and cheaper listings

- A LIST by a user who can see only some keys of a bucket sends fewer backend
  requests. Its pages can hold fewer than `max-keys` entries while
  `IsTruncated` is true, which S3 allows. Follow `NextContinuationToken`.
- On the filesystem backend, a LIST with a delimiter checks only the folders
  that its page shows. A folder with 3,000 sub-folders took 18,000 directory
  reads for three pages and now takes about 6,000.
- An object stored before the listing facts index existed lists with its
  stored size until the proxy reads its metadata once. A LIST now reads that
  metadata in the background, a few objects at a time, so the next LIST shows
  the original size. A LIST also remembers for one minute which objects have no
  facts, and does not look for them again in that minute.
- DeleteBucket checks that the bucket is empty with one LIST request.

### Changed — Fewer `HeadBucket` requests

S3 answers a request to a missing bucket with `NoSuchBucket`, so the proxy
checks that the bucket exists. PutObject and reads already used a 5-second
memory of found buckets. CopyObject, UploadPartCopy, the multipart requests and
the bucket sub-resource requests still sent their own `HeadBucket` request each
time. Now they use the same memory, and a copy checks its source bucket only
when the source object is missing. Many first requests to one bucket at the
same time share one `HeadBucket` request. `HeadBucket` from a client still
reaches the backend every time.

### Changed — The reference lock and the replication lease send half the requests

With a coordination bucket, each delta upload takes a lock object in that
bucket. The proxy read the lock object before it created it, and read it again
before it deleted it: 4 requests per upload. Now it creates the lock with a
conditional write and reads it only when another node holds it. It deletes the
lock with the ETag that its own write returned. A free lock now costs 2
requests. The replication lease works the same way.

### Changed — Write requests no longer wait for the config database

After each successful write or delete, the proxy records an object event in
the event outbox, which event delivery and replication read. When the config
database was free, the request wrote this row itself, with four disk syncs,
before it answered. Now every event goes to one background writer that
records the events of many requests in one transaction. The request answers
without waiting. A crash can lose the events of the writes from the last few
milliseconds before it. Scheduled replication copies those objects at its next
run, but a webhook receiver does not get those events.

### Changed — The proxy records object events only while something reads them

The outbox exists for event delivery and replication. A default install has
neither, and it still wrote one outbox row per write request and deleted the
row again a few seconds later. Now the proxy records events only while event
delivery is on, a replication rule is enabled, or an event listener read the
outbox in the last hour. Events from the time before you turn one of these on
are not kept, as before.

### Changed — Fewer database writes for event delivery and replication

Event delivery now claims a batch of events and records the results of the
whole batch in one transaction each. Before, it wrote each event on its own:
100 events to 2 endpoints wrote 913 database pages and now write 17. An idle
replication event consumer no longer writes to the database on every tick,
and a lifecycle run records the delete events of one page in one write.

### Changed — `/_/ready` answers from the backend health checks

Each `/_/ready` request sent a `ListBuckets` request to every storage backend.
With the Kubernetes operator, the kubelet and the routers probe each pod every
10 seconds, which made about 1,800 requests per hour per pod and backend. Now
`/_/ready` uses the result of the background health check while that result
is younger than twice the health interval, and sends no request. A backend that
stops answering makes the node not ready within 2 × the health interval (60
seconds by default). The operator's router also checks each pod once instead
of twice.

### Fixed — The file browser no longer sends folder-size requests in a loop

When a folder had a cached size scan, opening it made the browser send
`GET /_/api/admin/usage` requests without end, hundreds per second, for as long
as the folder stayed open. The table asked for the folder sizes each time its
list of folders changed, and the browser built a new list on every render, so
each answer started the next request. Now the browser sends one request per
folder visit.

## v2.0.8 — 2026-10-12

### Fixed — A list that finds nothing no longer sends a `HeadBucket` request every time

S3 answers a list of a missing bucket with `NoSuchBucket`, so when a
`ListObjects` request finds no keys, the proxy checks that the bucket exists.
This check sent a `HeadBucket` request every time, and did not use the 5-second
memory of the write paths. The file browser lists a folder again after it
deletes the folder's files, so this request came at the end of every folder
delete. On production, about 1 `HeadBucket` request in 30 to Hetzner Object
Storage takes 7 to 10 seconds. Now an empty list uses the same 5-second memory.

## v2.0.7 — 2026-10-11

### Fixed — A config apply no longer deletes the lease of the replication event consumer

The replication event consumer keeps its lease in a `replication_state` row
named `__event_consumer__`. Since v2.0.5, every config apply and every start
deletes the rows of replication rules that the config no longer has (before
that, only a rule delete did). That row is not a rule, so it was deleted each
time. The consumer lost a lease that
it held, and the log showed "dropped the runtime rows of 1 removed replication
rule(s)" although no rule was removed. Now the row is kept, and a replication
rule named `__event_consumer__` gets a warning, because it would share that row.

### Fixed — A bucket check sends one `HeadBucket` request, not two

A bucket that has no `backend` in its bucket policy is looked up on the
backends with a `HeadBucket` request, and the proxy remembers the answer for 30
seconds. When that answer was older, a check of the bucket (which every write
makes) sent one `HeadBucket` request to find the backend, and then a second one
to the same backend to ask the same question. Now the check uses the answer of
the first request. On a backend where some `HeadBucket` requests take seconds,
an upload after a quiet period waited for two of them. On production, about 1
`HeadBucket` request in 30 to Hetzner Object Storage took 7 to 10 seconds, and
one upload spent 16 seconds in two of them.

## v2.0.6 — 2026-10-11

### Fixed — A proxy no longer removes the multipart uploads of another proxy on the same host

Each proxy keeps the parts of its multipart uploads in a relay folder named by
its process id, and at startup it removed the relay folders of other processes
that were older than `DGP_RELAY_FOREIGN_MIN_AGE_SECS` (1 hour). It did not check
whether the other process was still running, so an upload that a sibling proxy
had kept open for more than an hour lost its parts, and its
`CompleteMultipartUpload` failed with `500`. Now a proxy removes such a folder
only when the process that made it is gone.

### Fixed — Replication no longer copies the same object again on every run

Since v2.0.5, the reconcile walk answers a pair from the parity cache when the
listing shows the same stored ETag and size as when the cache row was written.
A copy over an older copy of the same bytes keeps that ETag and size, so the
cache row kept the older copy's creation time. The newer-wins rule then saw the
source as newer on every run, and copied the object again each time. Now the
cache also compares the stored object's Last-Modified time, which every write
moves, so the next run reads such an object again and skips it.

### Fixed — The file browser counts each key of a bulk delete

The file browser sends a bulk delete in requests of 500 keys, and the proxy
answered each request once, after its last key. The progress bar moved only
when a whole request finished, so a delete of a folder of 2 files showed
"Deleting 0 of 2…" until the end and never "1 of 2". Now the browser asks for
a streamed answer (`Accept: application/x-ndjson`): the proxy sends a line with
the running totals as each key is deleted, then the usual answer, so the bar
counts each key without an extra request. The delete runs in a task of its
own, so a closed tab does not cut it, and a client that does not ask for the
stream gets the same JSON answer as before.

### Fixed — A folder of plain files is checked for its reference with one HEAD request

After a batch delete, the proxy checks each folder for a `reference.bin` that
is left alone, so that it can remove it. The check listed the folder first. A
folder of plain files, such as videos or images, never has a reference, so the
LIST request was wasted, and a LIST is the slower request on S3 backends. Now a
batch that deleted no delta sends one HEAD request for `reference.bin` and
lists the folder only when the reference exists.

### Added — Every backend request is timed, and a slow one says where its time went

The proxy timed only the requests of its clients. On production, a folder
delete spent 12.9 seconds in three backend requests and logged nothing, so
nobody could tell whether the backend answered slowly, the S3 client retried,
or the request waited in the client's rate limiter. Now every S3 request to a
storage backend, to the coordination bucket and from the health and capability
probes is timed in `deltaglider_backend_request_duration_seconds` (labels
`backend`, `operation`, `outcome`), and `deltaglider_backend_request_attempts_total`
counts its attempts, so retries show too. A request that takes 5 seconds or
longer (`DGP_BACKEND_SLOW_REQUEST_SECS`, plus one second for each MiB of an
upload's body) logs one `slow backend request` warning with the backend, the
operation, the bucket, the key or prefix, the status of each attempt, and the
time before the first attempt was sent.

## v2.0.5 — 2026-10-11

### Fixed — A delete lists one level of its folder, and stops at the first object

After each delete, the proxy checks whether the folder still holds an object
besides its delta reference (`reference.bin`), so that it can delete the
reference too. On S3 this check listed every object under the folder,
sub-folders included, and read every page before it decided; for a key at the
root of a bucket it listed the whole bucket. Now the check lists only the
folder's own level and stops at the first object, so it costs one small
listing request in the common case. A delete also no longer sends a DELETE
request for the other stored form of the key (`key` or `key.delta`) when its
HEAD request did not find it.

### Fixed — DeleteObjects finishes when the client disconnects, and records each deleted key

DeleteObjects deleted its keys one after another inside the request and stored
the deletion events only after the last key. A client disconnect or the
300-second request timeout cut it part-way: the deleted keys had no event, so
replication and webhooks never saw them, and the folder kept a `reference.bin`
that no request could remove. Now the proxy runs the batch in its own task,
records each key's event as soon as it is deleted, and works on 8 folders at a
time with one DELETE request per key. A delete that finds a key already gone
also removes a `reference.bin` that is left alone in that key's folder.

### Fixed — A slow backend stays open; only an unreachable or hung backend is closed

The health probe sent `ListBuckets` with a 5-second deadline, on a new
connection each time. A provider with slow listings, such as Hetzner, failed
the probe, and every bucket on it answered `503` although its requests still
worked. Now the probe sends `HeadBucket` on a bucket routed to the backend
(`ListBuckets` when none is), waits as long as a data request
(`DGP_BACKEND_REQUEST_TIMEOUT_SECS`), and keeps one connection per backend.
Only three results close the buckets: the probe cannot connect, the backend
refuses the credentials, or the backend gives no answer within the deadline on
two attempts in a row (it hangs). A periodic probe round also no longer
overwrites a newer verdict, or the verdict of a changed backend definition,
with its own older one.

### Fixed — One slow backend can no longer starve the other backends

All buckets shared one cap of 1024 request slots, and the wait for a slot had
no deadline, so requests to a slow backend stalled every other backend and the
admin UI. The spool budget for large reads and writes was shared in the same
way. Now, with more than one backend, the requests to one backend hold at most
75 % of the slots and of the spool budget (`DGP_BACKEND_SHARE_PERCENT`), and a
request over the share gets `503 SlowDown` at once. The wait for a slot now
counts against the request deadline.

### Fixed — A throttled upload is sent at most three times, and has a deadline

An upload that the backend answered with `503 SlowDown` was sent up to 12
times: four proxy attempts of three SDK attempts each. With no deadline, a
small upload to a stalled backend answered after 196 seconds (seen on
production). Now only the SDK retries (the proxy still retries Hetzner's `400`
that carries no request id), and an upload has the request deadline plus one
second per MiB of body. Each backend now has its own SDK retry budget and rate
limiter instead of one per region.

### Fixed — A config apply no longer stalls every bucket listing

Every ListObjects request read its page budget through the config lock, which
an apply holds while it probes the backends it changes. Now a listing never
waits for that lock. `/_/ready` also waits up to one second for a busy config
DB, instead of reporting `503` at once.

### Fixed — A slow `ListBuckets` no longer hides a backend's buckets

After one failed or slow bucket listing, S3 `ListBuckets` left the backend's
buckets out for 30 seconds, and with one backend it failed. Now the backend's
last known buckets stay in the list. A bucket that no backend holds is
remembered for 5 seconds, so requests for it no longer probe every backend.

### Fixed — One client with a wrong secret no longer locks out every client behind a proxy

The S3 lockout counted failed signatures per client address. Behind a reverse
proxy, every client has the proxy's address, so one CI job with a rotated
secret locked every S3 client out for 10 minutes. Now the S3 API counts
failures per address and access key, and a request whose signature verifies is
never refused because of another key.

### Fixed — The savings figure of a folder is cheap, and no longer refreshes every minute

The savings figure listed the folder with full metadata, so each delta that
the metadata cache did not hold cost one HEAD request, and it listed the whole
folder a second time, with no cap, to find the `reference.bin` baselines. The
file browser fetched it again on every 60-second refresh and after every batch
of a bulk delete, and a walk kept running after the user left the folder. Now
the figure comes from one listing of the folder: the original sizes come from
the proxy's size cache and the listing facts, and the baselines come from the
same pages. The proxy keeps the answer for 5 minutes and marks it as an
estimate when it does not know some original sizes. The browser fetches it
once per folder visit and once when a bulk action ends, and cancels it when
the user leaves the folder.

### Fixed — Admin scans list each object once, run once, and stop at their caps

A usage Refresh ran its own full scan inside the request, so a second click or
a second admin listed the whole bucket again, and when its HEAD requests
failed it wrote the stored sizes of the deltas into the counter as their
original sizes. A Refresh is now the bucket scan of the dashboard: a second
request waits for the scan that runs, the scan can be stopped, and a scan that
could not read every size keeps the counter and reports an estimate. The
"Compute size" scan now stops listing one key past its cap of 100,000 objects,
and at most two such scans list at the same time. The delta-efficiency scan
groups one listing of the bucket by folder instead of listing each folder's
subtree again, and a different `min_deltas` value filters the cached report.

### Fixed — The legacy-key check runs on request, once, with one HEAD per object

During a key rotation, the banner of the decrypt-only shim checked which
objects still use the legacy key each time the Backends page opened, with two
HEAD requests per object and two per delta reference, one reference at a time.
Now the check runs only when you click **Check usage**, sends one HEAD request
per object and per reference (at most 8 reference requests at a time), and the
proxy keeps a result for 60 seconds; requests that arrive during a scan wait
for it. **Check again** asks for a fresh count (`fresh=true`). **Clear legacy
key** stays disabled until a check finds no such object.

### Fixed — A filtered LIST reads sizes and metadata only for the page it returns

For a user whose policy hides most keys, each page of the internal scan read
the listing facts, and with `metadata=true` sent a HEAD request, for keys that
the filter then dropped. The proxy now reads sizes and metadata only for the
entries of the page that it returns. The scan limit
`advanced.filtered_list_max_engine_pages` counted pages, but one page can send
a second backend LIST request or a confirmation request; now it counts the
backend requests themselves, so a limit of 50 sends about 50 requests.

### Fixed — Bulk copy and move run in batches, show their progress, can be cancelled, and run in parallel

A bulk copy or move sent the whole selection in one request, which the proxy
ran one object at a time, so the browser showed a spinner for minutes or hours
with no way to stop it, and a selection of many folders was listed in full
before the proxy refused more than 10,000 objects. Now copy and move work like
the bulk delete: batches of at most 500 objects, a progress bar, a Cancel
button that stops after the current batch, and a warning before the page
closes. The browser checks the whole plan before the first batch and stops
listing folders as soon as the selection passes 10,000 objects (also for a
ZIP). A move removes the sources of a batch only when every copy of that batch
succeeded. On the server, a batch works on 4 destination folders at the same
time.

### Fixed — The object table sends at most 6 HEAD requests at the same time

To show the storage type and stored size of each file on a page, the object
table sent one HEAD request per row at once, up to 500, and each one costs the
proxy two backend HEAD requests. These requests kept running after the user
left the folder. Now the table keeps at most 6 requests in flight and queues
the rest, and leaving the folder cancels them.

### Fixed — Other views no longer list the last bucket every minute; a lifecycle preview is reused

The file browser stayed active behind Settings, Upload and the docs and listed
the root of the last bucket every 60 seconds. Now it lists only while the
browser view is shown. Each open of a lifecycle rule's Preview tab and of its
Run-now confirmation computed a new preview, which reads the metadata of every
object in the rule's scope; now the browser reuses a preview for 5 minutes,
**Refresh preview** computes a new one, and a run or a change to the lifecycle
rules discards the old one.

### Fixed — Concurrent reads of deltas download their reference once

Every cold GET of a delta downloaded the reference of its folder, also while
other GETs of the same folder were downloading it. A GET of a delta above the
spool threshold (16 MiB) downloaded the whole reference on every request, so
20 CI runners that fetched one 500 MB artifact pulled 10 GB from the backend.
Now concurrent cold GETs wait for one download. A large delta GET keeps the
reference in the spool after it checks it against the delta's SHA-256, and the
other large reads of the folder use that file for `range_spool_ttl_secs`. A
delta that fails its checksum no longer evicts a good cached reference.

### Fixed — Listings send fewer backend requests

On S3, a full page of 1000 keys needed a second backend page, and most pages
also sent a probe for a key of an earlier page. Now a page holds the keys that
one backend page proves complete; it can hold fewer than `max-keys` while
`IsTruncated` stays true, as S3 allows. A backend that answers
`IsTruncated=true` without a continuation token now fails the listing instead
of looping. On a filesystem bucket, a listing without a delimiter (`aws s3 ls
--recursive`, sync, rclone) walked and read the metadata of every file under
the prefix for every page; now it walks the folders in key order and stops
after the page.

### Fixed — Fewer fixed requests per operation

A HEAD of a missing key now costs 2 backend requests, not 3. UploadPart and
the copy destination check send one HeadBucket per bucket per 5 seconds
instead of one per request. Listing facts that a HEAD learns are written
through the facts queue, at most 32 at a time, instead of one background task
per object, which could put about 200 PUT requests in flight against a slow
backend. Legacy reference migration reads each reference once.

A write of a new key no longer sends a DELETE request for the key's other
stored form (`k.delta` after a plain write, `k` after a delta write) when the
read before the write found no object; an overwrite still removes the stale
form. A conditional PUT (`If-None-Match: *` or `If-Match`) sends 2 HEAD
requests instead of 4, because the write uses what the precondition check
read. A delta PUT reads its folder's `reference.bin` with one HEAD request
instead of two. PutObject, DeleteObject, and a GetObject or HeadObject request that does
not find its key now use the cached bucket check too, so they send no
HeadBucket request for a bucket that the proxy found in the last 5 seconds. A
DeleteBucket request through the same instance clears that cache at once; a
bucket deleted in another way can answer `NoSuchKey` or `204` until the 5
seconds end.

### Fixed — The bucket size counter stays right when requests fail or are cut

Before a write, the proxy reads the object that the write replaces, so that an
overwrite does not change the object count. When that read failed with a
timeout or a `503`, the proxy counted the write as a new object. Now the proxy
stores the object, leaves the counter unchanged and marks the bucket for a
Refresh. Each write and each delete now records its change right after the
backend request that makes it, so a request timeout or a client disconnect
later in the request no longer leaves the counter wrong. Removing a reference
on an encrypted S3 backend subtracts the size that the store added, not the
encrypted size. DeleteBucket removes the bucket's counter, so `/_/stats` and a
bucket created again under the same name start clean. A `reference.bin` that a
replication copy seeds is counted as soon as it is written, also when the copy
fails after it. The metrics
`deltaglider_delta_bytes_saved_total` and `delta_decisions_total` count only a
delta that was stored.

### Fixed — Quotas count the data that was in the bucket before the proxy counted it

The quota trusted the running counter, which only sees writes since it
started. Data already in the bucket was missing from it, so a bucket could
grow past its quota by all of that data. Now the counter counts for the quota
only after a Refresh. Until then, the proxy also uses the size from its usage
scanner and takes the larger number. An overwrite at the limit that adds no
bytes is now accepted, also when it comes from the bulk copy of the file
browser, which judged each copied object as a new object.

### Fixed — The config database gives space back, and client writes no longer wait for it

The proxy deletes outbox rows after 24 hours, but the database file kept their
pages (the production file was 70 % free pages), and the sync uploaded the
whole file. The first start of this release converts the database once and
logs how long that took; after that, every cleanup gives the free pages back.
Each client PUT and DELETE also waited for the config database to record its
event, and the sync upload held the database while it read the whole file. Now
an event is written at once when the database is free and otherwise waits in
an ordered queue, which a graceful shutdown writes before exit. The sync reads
the file without holding the database and reads it again if a write happened
during the read.

### Fixed — CopyObject copies large plain objects up to 5 GiB

CopyObject refused sources larger than `max_object_size` (100 MiB by default),
so rclone and mc copies of larger objects failed. A destination that stores
the object as it is now accepts a source up to 5 GiB, streamed through the
spool. A destination that can become a delta keeps the `max_object_size`
limit. The config check now warns when `max_object_size` is above 5 GiB,
because S3 accepts at most 5 GiB in one PUT.

### Fixed — A CompleteMultipartUpload that outlives its request delays maintenance jobs

The store of a CompleteMultipartUpload continues after a client disconnect or
a request timeout. The maintenance gate stopped counting it when the request
ended, so a migrate or re-encrypt job could start while the object was still
being written. Now the store counts as a write until it ends.

### Fixed — Rare failures no longer escalate

A config DB read error during an IAM sync no longer empties the IAM state; the
node keeps its users and providers and retries at the next poll. When the
capability probe's final `If-Match` write landed but its response was lost,
the backend was marked unable to do conditional writes until restart; now the
probe reads the key back and counts its own write. With `config_sync_bucket`
set, a reference-lock request that never answered held a delta write until the
300-second request timeout; now every request of the coordination client
(config sync, leases, reference locks, capability probes) ends after
`DGP_BACKEND_REQUEST_TIMEOUT_SECS` (a config database upload gets one more
second per MiB), uses an SDK retry partition of its own, and an unanswered
reference-lock request fails the write with a retryable `503`, not `500`. The
bootstrap password is one session principal for every admin, so the 11th admin
login logged another admin out; the cap is now 100, and each open-mode browser
session counts on its own.

### Fixed — Replication deletes, reconciles and copies send far fewer requests

The event consumer replayed each source delete alone: one HEAD request to the
source (two or three requests on S3), then a destination delete that listed
the destination folder again. Now the consumer checks that the source keys are
still gone with one listing of each source folder, and it sends the deletes of
a batch together, so each destination folder is checked once for a reference
to remove. A key that was created again since its delete keeps its destination
copy. The reconcile run deletes the same way, one finished folder at a time.

A converged reconcile sent two engine HEAD requests (four S3 requests) for
every object present on both sides, on every run. Now a pair whose stored ETag
and size did not change since the last HEAD gets its answer from the parity
cache, and the walk sends HEAD requests only for the other pairs,
`dir_concurrency` at a time. A run's budget of 1,000,000 requests now counts
listing pages, HEAD requests, copies and deletes, not only listing pages.

Each copy attempt sent two HEAD requests to the source, although the caller
had just read the source's metadata, and the copy loop sent a throttled copy
three times on top of the three attempts of the S3 client. Now a copy sends a
source HEAD only when the caller has no metadata, and the copy loop tries again
only when the source changed during the copy or the proxy itself was busy.

Verify counted its cap in objects that the rule's globs kept, so a rule that
keeps few keys listed the whole bucket. It also wrote a cache row for every
destination key, which nothing read, in one transaction that held the config
database lock. Now the cap counts the objects that Verify lists, Verify keeps
rows only for keys on both sides, writes at most 1,000 rows each time it holds
the lock, and gives the freed pages back to the disk.

### Fixed — A failing or unavailable backend no longer receives the full volume of background jobs

When the destination of a replication rule refused copies, the event consumer
still tried every key of each batch every 30 seconds, and each attempt read the
whole source object; a destination HEAD request that failed counted as "the
object is absent", so the consumer copied on it. Now the consumer stops a
rule's drain at the first error that no object can pass, or after 3 throttled
requests with nothing done, and waits 30 seconds before the next drain,
doubling up to 10 minutes. A failed destination HEAD request keeps the key's
event for later.

Background jobs also ignored the backend health gate, so they sent their full
volume to a backend that the proxy had marked unavailable, and that load kept
the health probe failing for every client. Now a replication rule whose source
or destination backend is unavailable defers with its cursor and events, a
lifecycle rule stays due, and a maintenance job waits in the queue, 30 seconds
at a time. A run-now request for such a replication or lifecycle rule answers
`503` and names the backend.

### Fixed — Background jobs survive a backend that times out now and then

A migration read any error from a HEAD request to the destination as a missing
copy, so one timeout in the verify phase failed the job, and the job then
deleted every copy that it had made. Now a failed HEAD or listing request is
sent again, and only a "not found" answer counts as missing. When the backend
still does not answer, the job goes back to the queue with its cursor and its
copies and runs again after a pause; after 5 such stops without progress it
fails, keeps the copies, and its message says how to reuse them.

When the first listing of a resumed job failed for any reason, the job threw
its cursor away and started again from the first page. Now a listing that
fails because the backend is slow is sent again with the same cursor, up to 5
times, and only a cursor that the backend refuses restarts the job.
Re-encrypt, migrate and backfill jobs also work on 4 objects of a page at the
same time instead of one.

### Fixed — Lifecycle, `rm -r` and `sync --delete` send fewer requests

Each hourly lifecycle run sent a HEAD request for every delta object, because
the proxy kept these answers for 10 minutes only, so a bucket of 100,000 deltas
where nothing expires cost about 100,000 HEAD requests an hour. Now the proxy
keeps each object's creation time and size from one run to the next, matched to
the ETag, size and Last-Modified time that the listing shows, so an object
that did not change costs no HEAD request. A preview of the same rule answers
from the last walk for 60 seconds, and a run after a preview uses it.

Lifecycle, `rm -r` and `sync --delete` deleted one key at a time and listed the
key's folder after each one to find a `reference.bin` to remove. Now each page
of keys goes out as one batch, which checks each folder once. `sync` also no
longer copies an unchanged delta again when the listing could not read its
real size.

### Fixed — Removed job rules leave no rows behind

A replication or lifecycle rule that was removed or renamed kept its state, run
history and failure rows in the config database, so a rule added again under
the same name showed the old rule's runs. Now the proxy drops these rows at
boot and after every config change, through the admin API or a background
apply.

### Fixed — A condition list with a wrong value no longer breaks a user's other grants

When the proxy checked a condition at save time, it read a value list only up
to the first value that matched. A condition such as `BoolIfExists` on
`aws:SourceIp` with `["true", "10.0.0.0/8"]` passed the check, and then failed
on every request that carries a source IP. That failure denied the user's
other grants too. Now the proxy checks each value of the list and refuses such
a condition when the rule is saved.

## v2.0.4 — 2026-10-10

### Fixed — One slow request no longer closes every bucket of its backend

When a request to an S3 backend timed out or found no connection, the proxy
marked the whole backend unreachable at once. Every bucket on that backend
then answered `503 ServiceUnavailable` until the next health probe, up to 30
seconds later. On a busy backend where one request among thousands is slow,
this closed the backend again and again. Now a failed request only starts a
health probe of its backend. The proxy closes the buckets only when that probe
fails too, so a backend that is really down is still closed within one probe
(about 10 seconds for a hung backend). When the probe succeeds, the buckets
stay open, and the proxy logs one warning that names the failed request. When
`DGP_BACKEND_HEALTH_INTERVAL_SECS=0` or `DGP_BOOT_BACKEND_PROBE=off` turns the
health loop off, a failed request no longer closes the backend, because
nothing would open it again.

### Fixed — A folder's savings figure no longer sends a HEAD request per folder

To find the delta references under a folder, the savings figure of the file
browser listed every object of the bucket. Then it sent a HEAD request for a
`reference.bin` in each folder under the selected one, one at a time. It did
this also in folders that never held a delta, such as folders of screenshots.
Each of these requests answered "not found" and logged a warning. The cap of
1000 counted only the references that it found, so it did not stop these
requests. On a bucket with many folders, one savings request sent thousands of
HEAD requests, and a slow backend timed out on them and on every other
request too. Now the proxy lists only the objects under the selected folder
and takes the references from that listing. It sends a HEAD request only for
a folder that holds a reference, 8 at a time. The figure shows `+` only when
more references remain than the cap. The dashboard scan, the usage refresh,
the CLI `stats` command, the re-encryption job, the legacy-reference migration
and the legacy-key report of the Backends page use the same listing.

### Fixed — Deleting folders on S3 no longer reads every remaining object again

After each object that a delete removed, the proxy checked whether the folder
still held anything other than its delta reference (`reference.bin`), so that
it could delete the reference too. On S3 this check listed the folder and also
sent a HEAD request for every delta still in it, to read sizes that the check
did not use. A bulk delete from the file browser removed one object at a time,
so a folder of N deltas cost N listings and about N²/2 HEAD requests. Now the
check reads the listing only. A bulk delete and a bulk move check each folder
once, after its last object, and a bulk delete works on 8 folders at the same
time. The objects of one folder still go one after another, because each
folder has one lock.

The check also counted the objects of subfolders on S3, but not on the
filesystem backend. A delta always uses the reference of its own folder, so
those objects did not need the parent's reference. But while one remained, the
parent's reference stayed in the bucket after the parent's last object was
deleted. Now S3 counts only the folder's own objects, as the filesystem
backend does. For the same reason, the delta-efficiency report no longer
counts a subfolder's objects in its parent folder too.

### Fixed — A bulk delete of many folders shows its progress and can be cancelled

When you deleted a page of selected folders in the file browser, the browser
first listed the folders one at a time. Then it sent every key in one delete
request. The page did not change until that request ended, and for 50 folders
that took many minutes. A selection of more than 10,000 objects failed at the
end, because the server takes at most 10,000 keys in one request. A tab that
was closed during the request stopped the delete partway, and objects that
could not be deleted were not reported. Now the browser lists four folders at
a time and then sends the keys in batches of 500. The selection bar shows the
phase ("Listing folders 12 of 50…", then "Deleting 3,400 of 9,800…"), a
progress bar and a Cancel button. Cancel lets the current batch finish, sends
no more batches, and reports how many objects were deleted. The listing
reloads after each batch, so the deleted folders leave the page as the delete
goes on. A selection of any size can be deleted. The browser asks before you
leave the page while a delete runs. When some objects fail, a warning says how
many. An error message says how many objects were deleted before the error.

### Fixed — An expired session sends the file browser to the sign-in screen

When the session expired while the file browser was open (for example
overnight, because a session lasts 4 hours), the page stayed on screen and
said nothing. It still listed files, because the page keeps the S3 keys in
memory and signs each request with them. But the bulk actions, the folder
sizes and the admin reads were gone, and the account menu still said
"Administrator". Now the browser shows "Your session expired" and opens the
sign-in screen when the session check finds the session expired, in every
view. The page also checks the session when its tab becomes visible again,
not only every 5 minutes. The "Signed in for files only" tip no longer says
that bulk actions need an administrator sign-in: they work in a files-only
session since v2.0.0.

## v2.0.3 — 2026-10-09

### Fixed — A filesystem listing names each object by its file

On the filesystem backend, a listing without a delimiter took each key from
the metadata stored with the file, not from the file name. A delta stored
without that metadata was listed as `name.delta`, which no request can
delete, so a mirror tool failed on it at every run. A copy made by
replication or a bulk copy cloned the metadata of its source, so a copy
under a new name was listed under the source's name. An object whose
metadata could not be read was left out of every listing, so a mirror tool
deleted its copies. Now every listing names each object by its file, and an
object whose metadata cannot be read is listed with its stored size and
date.

### Fixed — A disk fault no longer reads as a missing file on the filesystem backend

The filesystem backend checked whether a file or a directory existed, and
it read every error of that check (a disk fault, a permission error) as "it
does not exist". So, on a disk fault, a PUT could write a new delta
reference over the live one, and the objects stored as deltas against it
could not be read again. A DELETE could remove the delta reference while
deltas still needed it, or answer success without deleting. A listing could
come back empty, and a mirror tool then deleted its copies, and a bucket
could look missing. Now only "no such file" means that a file does not
exist. Every other error fails the request, and nothing changes.

### Security — A folder selection reads only what the user can see

When a user without admin rights selected a folder in the file browser, the
proxy listed every key under the folder and only then skipped the keys that
the user may not see. A folder with millions of hidden keys made one request
read all of them. Now the folder listing uses the same walk as an S3 `LIST`:
it reads only the prefixes that the user's policy can reach, and when it must
skip hidden keys, it reads at most `advanced.filtered_list_max_engine_pages`
backend pages for the whole folder. A folder that this limit cannot read to
its end fails with `400`, because a partial folder must not become the
selection of a copy, move or delete.

### Security — ZIP entry names cannot point outside the extraction folder

The ZIP download named each entry after its object key below the shared
folder. A key is chosen by whoever writes the object, so a name could start
with `/` (the key `a//etc/passwd` with the folder `a/` cut), hold `\` (a
folder separator for Windows tools), or start with a drive such as `C:`.
Some extractors then wrote such an entry outside the folder the user chose.
Now such a name is percent-escaped, and every other name is unchanged.

### Fixed — A masked secret that cannot be restored is refused by name

A config write that kept a masked value (`__redacted__`) which the proxy
could not put back ended in four different ways: a webhook header was
dropped, the Slack bot token or the webhook URL was cleared, and a masked
entry of an edited `webhook_urls` list stayed and was refused with advice to
set `event_delivery.allow_local`. Now every such write is refused at once
with a message that names the field and says what to enter. A masked URL
list may also grow: URLs appended after the masked ones are kept.

### Fixed — A backup no longer holds values that come from `${env:…}` references

A full backup's `secrets.json` held the resolved value of every secret that
the config file takes from a `${env:NAME}` reference: the bootstrap SigV4
secret, the S3 credentials of a backend, an encryption key, the Slack bot
token, webhook header values and webhook URLs. A restore then wrote those
values over the `${env:NAME}` references in the restored config, so the
config file held the other host's secrets in plain text. A Slack webhook
list that mixed a reference and a masked URL was also refused at restore
(`422`). Now the backup carries only literal secrets, the restore fills
only the values that the export masked, and every `${env:NAME}` reference
stays a reference. A backup from an earlier release still restores: its
values for referenced slots are ignored, so set the variables on the new
instance (and list them in `DGP_CONFIG_ENV_ALLOWLIST` when the new boot
config does not use them).

### Fixed — An abandoned filesystem write no longer lands late

- On a filesystem backend, a write renamed its temp file into place on a
  detached task. When the client went away mid-upload, the proxy released
  the folder lock, but the detached task still renamed. A later upload to
  the same key could then be overwritten by the abandoned one. Now the
  rename checks that its caller is still waiting; an abandoned write
  removes its temp file and does not rename.

### Fixed — Storage faults no longer make objects vanish or come back

- On a filesystem backend, an object whose metadata could not be read was
  left out when the proxy checked whether a folder still held objects. A
  delete of the last other object then removed the folder's delta
  reference, and the unreadable object could never be read again. Now such
  an object counts as present.
- An I/O error while the proxy read an object's metadata (a permission
  error, a disk fault) counted as "no such object": HEAD and GET answered
  `404`, DELETE answered `204` without deleting, and a PUT with
  `If-None-Match: *` overwrote the object. Now the request fails with an
  error and changes nothing.
- When a DELETE removed an object but could not remove an older second copy
  of it (left behind by an interrupted upload), it still answered success,
  and the older copy then came back as the object. Now the DELETE removes
  the older copy first. When either step fails, the DELETE fails and the
  object stays as it was, and a retry removes both. On an S3 backend, a
  conditional delete (a lifecycle expiry, the source delete of a move) also
  pins the older copy that it saw, so a newer object that another proxy
  instance writes under the same name during the delete is never removed.
- `POST /_/api/admin/migrate` (the legacy reference migration) wrote the
  legacy bytes back over an object that a client had stored later under the
  same name. Now it leaves such an object alone and only renames the
  reference.

### Fixed — A failed migrate flip cannot leave the routing split

A migrate job switches a bucket to its new backend and saves the
configuration file in one step. When the save failed and the proxy also
could not rebuild the previous storage setup, it restored the previous
configuration but kept serving the bucket from the new backend. New writes
then went where the configuration did not point, and a later cleanup could
remove them. Now the proxy also restores the storage setup that served the
previous configuration.

### Fixed — The bucket scan ends when its result is ready

The diagnostics bucket scan marked its progress as finished after the last
page of the object listing, but it then still read the delta references.
The GUI ended the scan too early: the bucket dropped out of the totals,
"Scan all" started the next bucket on top of it, and the stored size
excluded the references. Now the scan reports "finished" only after its
result, references included, is recorded. A scan that fails or is stopped
also ends with a last message that carries its error: the GUI shows the
error, keeps the previous result, and "Scan all" goes on with the next
bucket. When the GUI loses the progress of a scan, it stops the queue and
says so, instead of starting the next scan beside it.

### Fixed — Selecting a folder of exactly 10,000 objects works

The bulk copy, move, delete and ZIP endpoints accept up to 10,000 keys. The
listing that the admin GUI uses to select a whole folder reported a folder
of exactly 10,000 objects as "more than 10,000", so the GUI refused the
selection. Now only a folder with more keys than that is reported as too
large.

### Fixed — The Jobs screen always shows the running maintenance job

`GET /_/api/admin/jobs` listed the 50 newest maintenance jobs, but the
worker runs the oldest queued job first. With more than 50 jobs (for example
a re-encrypt of 60 buckets), the running job and its Cancel button were not
shown. Now every queued, running or cancelling job is listed, plus the
newest finished ones.

### Fixed — The implicit default backend cannot be deleted

Without a `default_backend` key, the first named backend holds every
bucket that has no route. The admin API refused to delete only a backend
named in `default_backend`, so it deleted the implicit default, and every
such bucket then answered `NoSuchBucket`. Now the implicit default is
refused too, and the backend list marks it as the default.

### Fixed — The IAM import preview shows a deletion of every mapping rule

A full-IAM YAML import without `group_mapping_rules` deletes every group
mapping rule. The preview counted that as 0 rules, and when it was the only
change it reported "no changes", so the GUI disabled Apply while a direct
API apply still deleted every rule. Now the preview counts the rules it
deletes and reports a change.

### Fixed — An admin change finishes even when the browser disconnects

When the client of an admin request disconnected (a closed tab, a client
timeout, a dropped network), the proxy stopped the request where it was. A
change could then stay half done: a bucket route saved without its bucket, a
restored configuration without the restored IAM database, a deleted user or
a revoked key whose change never reached the other nodes, or a new sign-in
provider whose change never reached the other nodes. Now every
admin request that changes state runs to its end, whether or not the client
still waits for the answer.

### Fixed — A short `${env:…}` value goes back only where it came from

When the proxy saves its configuration, it writes `${env:NAME}` back in
place of each value that came from the environment. It found those values
by their text. After an operator changed the field that a short value such
as `us-east-1` had filled, the proxy could write `${env:DR_REGION}` into
another field that held the same text, for example the region of another
backend. Now the proxy remembers where each short value came from and
writes the reference back only there, and only while the value is
unchanged. When a configuration section is saved with the reference in it
at another place (a renamed backend, a moved list item), the place moves
with it. A secret-length value is still replaced wherever it appears.

### Fixed — Config validate refuses what the apply refuses

The admin validate endpoints (`POST /config/validate` and
`POST /config/section/<name>/validate`) answered `ok: true` for some changes
that the apply then refused with `422`: a configuration error that also
stops the proxy at startup, a webhook URL that every delivery would refuse,
and a sync bucket without `DGP_CONFIG_DB_KEY`. Now validate runs the same
checks and answers `422`. The live backend probes still run only when you
apply.

### Security — Allowlisted env values no longer echo in validate responses

An admin config validate (and a refused apply) replaces every resolved
`${env:…}` value with its reference before it answers. A value resolved
through `DGP_CONFIG_ENV_ALLOWLIST`, which the boot config file did not use,
was missing from that list, so the response showed the value in plain text,
for example in a warning about a bucket alias. Now such values are hidden
too, for a section write, a whole-document validate or apply, and every
other config write.

### Fixed — Editing a masked webhook list cannot bring back a deleted URL

In Slack incoming-webhook mode, the exported `webhook_urls` list shows each
URL masked. When an operator deleted one entry and added another, the list
kept its length, and the proxy put the old URLs back by position: the
deleted URL returned and the kept one was lost. Now the proxy restores the
masked entries only when every visible entry is unchanged at its position.
Otherwise the masked entry stays masked, and the apply asks for the real URL.

### Fixed — A `$` in a multi-line text no longer doubles at each save

The proxy writes a literal `$` as `$$` in the configuration file and reads
`$$` back as `$`. In a multi-line text (`|` or `>`), a line that started
with `#` was read as a comment, so its `$$` stayed `$$`: a reject message
line such as `# Fee: $5` became `$$5`, then `$$$$5` after the next save.
Now such a line is text, and `${env:…}` on it is expanded too.

### Security — `DGP_CONFIG_ENV_ALLOWLIST` never admits the config-DB key

`DGP_CONFIG_ENV_ALLOWLIST` lets an admin request resolve extra environment
variables. Its built-in exclusions covered the bootstrap, encryption-key
and `SECRET` variables, but not `DGP_CONFIG_DB_KEY`,
`DGP_CONFIG_DB_KEY_PREVIOUS`, `DGP_METRICS_BEARER_TOKEN` or
`DGP_ADMIN_PASSWORD_HASH`. With an allowlist of `*` or `DGP_*`, an admin
could put `${env:DGP_CONFIG_DB_KEY}` into a webhook header and receive the
key. Now every `DGP_*` variable that holds a key, secret, token or password
hash is excluded, and a `*` pattern never matches a `DGP_*` variable.

### Fixed — `${env:NAME:-default}` keeps its default when the proxy saves the file

When `NAME` was set at startup, a change in the admin GUI saved the
reference as `${env:NAME}` without its default. The next start without
`NAME` then failed with a missing-variable error. Now the saved file and the
export keep the reference as it was written. A name that the file writes
with two different defaults, or once with a default and once without,
keeps no default: every reference to it stays required, so a secret never
falls back to another field's default.

### Fixed — `${env:…}` in a lifecycle count or an admission status loads again

Since v2.0.0, a configuration with `count: ${env:KEEP}` in a `retain-newest`
lifecycle rule, `status: ${env:S}` in an admission `reject` action,
`delete_source_after_success: ${env:D}` or `min_size_bytes: ${env:M}`
failed to load with "data did not match any variant of untagged enum", and
the proxy did not start. These fields now accept a value from the
environment.

### Fixed — `${env:…}` inside a glob, a list or a block text stays plain text

Since v2.0.0, a reference that fills a whole YAML value is replaced by a
tagged string, so that YAML does not turn the value into a number or a
bool. The proxy also tagged a reference that was only part of a value when
a `{`, `[` or `,` came before it, and every reference in a block text
(`|` or `>`). An exclude glob such as `keep/*.{pin,${env:EXTRA}}` then held
the text `!envref "lock"`, so a lifecycle rule deleted the objects that it
was meant to keep. Values such as `a,${env:X}` and `http://[${env:V6}]:9000`
broke the same way. Now only a reference that is a whole value is tagged.

### Fixed — Bulk ZIP and move: non-ASCII folders, commas in keys, aliased buckets

- A ZIP download of objects from folders with non-ASCII names (for example
  `docs/` and `日本/`) closed the connection without a response, because
  the proxy cut a name inside a character.
- A ZIP download of a key that contains a comma split the key in two: the
  archive left the object out, or held an unrelated object. The admin GUI
  now sends the bucket once, the folder that the keys share once, and the
  keys below that folder as a JSON array (new `bucket` and `prefix`
  parameters), so one ZIP holds at least as many keys as before. The older
  `bucket/key` form is still accepted, and an entry that is not `bucket/key`
  fails the request with `400`.
- A bulk move between two bucket names that point to the same storage
  (`alias`) copied each object onto itself and then deleted it, so the
  object was lost under both names. Now the move sees that the two names are
  one bucket and keeps the object.

### Fixed — "Create bucket here" no longer moves an existing bucket

`POST /_/api/admin/buckets` with the name of a bucket that already existed
on another backend routed the name to the new backend and created an empty
bucket there. The objects of the bucket then disappeared for every client.
Now the request is refused with `409`; a migrate job moves a bucket to
another backend.

### Fixed — A full backup restores Slack incoming-webhook URLs

In Slack format without a bot token, the URL of an incoming webhook is its
credential, so a backup's `config.yaml` masks it. The backup did not save
the URL in `secrets.json`, so a restore on another instance lost a single
`webhook_url` and refused a `webhook_urls` list. Now the backup saves the
URLs and the restore puts them back.

### Fixed — Saving the access section keeps declarative IAM secrets

The access section of the admin API hides each declarative user's secret
key and each auth provider's client secret. When the admin GUI sent the
section back, for example after a change on the Credentials page, the proxy
stored the hidden values: an empty secret key, and no client secret, in
memory and in the YAML file. Now an entry that comes back without its secret
keeps the current one, matched by name (a user only while its access key id
is the same).

### Fixed — A declarative flip with only an auth provider no longer wipes the users

A switch from `iam_mode: gui` to `declarative` with no `iam_users` and no
`iam_groups` is refused, because the reconcile would delete every local user
and group. A YAML that declared an auth provider or a mapping rule passed
this check anyway, and the reconcile then deleted every user and group.
Now such a switch is refused too.

### Fixed — A mapping rule can be set back to "All providers"

The admin GUI sends `"provider_id": null` to change a group mapping rule's
scope to all providers. The proxy read `null` as "not sent", answered `200`,
and left the rule scoped to its old provider. Now `null` clears the scope.

### Security — Admin jobs and scans refuse the coordination bucket

The admin API refused the coordination bucket (`config_sync_bucket`) for
object operations, but a re-encrypt, metadata-backfill or migrate job and
the bucket, usage and delta-efficiency scans accepted it. A re-encrypt job
there encrypted the synced IAM database and the lease objects, so the other
nodes could no longer read them. Now every admin request that names a bucket
answers `403` for the coordination bucket: jobs, scans (opening the scan
progress stream starts a scan), the savings and delta-efficiency reads, the
legacy-reference migration, and the bulk object operations. A job that an
earlier release queued on that bucket fails when it resumes after the
upgrade, before it touches the bucket.

### Security — The replay window covers signatures dated ahead of the clock

The proxy accepts a signature that is dated up to the clock skew
(`DGP_CLOCK_SKEW_SECONDS`, 900 s) in the future, so a signature stays valid
for up to twice the skew after its first use. The replay window was the
skew, and the cache cleanup also cut any longer window down to the skew, so
such a request could be replayed in the second half of its valid life. Now
the default window (`DGP_REPLAY_WINDOW_SECS`) is twice the skew (1800 s),
and the cleanup keeps every signature for the whole configured window.

### Security — An IAM import cannot take over a user that an OAuth sign-in created

A declarative apply or a full-IAM import refused a local user whose name
matched a user that an OAuth sign-in had created, but only when the entry
had no `auth_source`. An entry with `auth_source: external`, another access
key and admin groups updated that user, so the person who held the OAuth
account got the new access key and groups at the next sign-in. Now any entry
with another access key than the OAuth user of the same name is refused.

### Security — A replayed request stays refused after a retry succeeded

When an SDK retries a PUT or DELETE in the second in which it signed it, the
retry carries the same signature, and the proxy serves it. If the retry
succeeded and the first copy then failed, the first copy removed the
signature from the replay cache, so a captured copy of the request could be
sent again later and was accepted. Now a copy that succeeds keeps the
signature in the cache until the replay window ends, and the proxy serves a
retry only within one second after the first copy, however many retries
succeed.

### Security — IAM conditions: three cases that showed or granted too much

- A Deny rule on a sub-folder (for example `Deny` on `photos/secret/*`
  under an `Allow` on the whole bucket) hid the objects in the folder, but a
  listing with `delimiter=/` still showed the names of its sub-folders. Now
  a Deny on `list` hides the folder names too. A Deny on `read` alone hides
  no name, as in AWS: the listing shows the keys and their folders, and the
  read of an object is refused.
- A negated condition with several values, such as `NotIpAddress` with two
  networks or `StringNotLike` with two prefixes, was true when the request
  missed only one of the values. A Deny then also refused the allowed
  networks, and an Allow let the excluded prefixes through. AWS reads such a
  condition as "matches none of the values". Now the proxy refuses this
  shape when you save the rule, also with `ForAllValues:` or
  `ForAnyValue:`, and an existing Allow rule of this shape grants nothing.
  A negated condition with one value works as before.
- A condition that the proxy cannot evaluate passed validation: a value of
  the wrong type (`Null` with `"true"` in quotes, a number for a string
  operator, a number for a date), an empty list, an IP or number operator on
  `s3:prefix`, or a network such as `10.0.0.0/33`. Every request that reached
  such a rule then failed its permission check, so the rule also took away
  the user's other grants, and a Deny rule hid nothing in listings. Now the
  proxy asks its policy engine whether it can read each value when you save
  the rule, and refuses it with a message that names the rule. A rule that is
  already stored (synced from an older instance, for example) is contained:
  an Allow rule grants nothing, and a Deny rule applies without its
  condition. A declarative YAML file with such a rule still starts the
  proxy: the proxy logs an error that names the rule and contains it, and a
  backup restore keeps the user instead of skipping it. `config lint` and a
  config apply refuse the rule, so run `config lint` on your YAML before you
  upgrade. Before, `config lint` passed such a file, and the proxy refused to
  start with it.

### Security — A successful sign-in no longer clears the failure count of its address

The proxy counts failed sign-ins for each client address and locks the
address out after too many. Several successful requests cleared that count:
a signed S3 request, an admin or browser sign-in, a `/_/metrics` request with
the correct bearer token, a completed OAuth sign-in, a request that only
started an OAuth sign-in, and an open-mode browser session. The count holds
guesses at every secret, but each of these requests proves at most one
secret. A client that held any working credential could therefore guess
other secrets without limit, because it cleared the count after every few
guesses. Now no request clears the count of its address. The count ends when
its window ends (`DGP_RATE_LIMIT_WINDOW_SECS`) or when the lockout ends. A
successful admin sign-in still clears the failure count of its own account.
The progressive delay now slows only the refused response, never a request
that succeeds.

Clients that reach the proxy from one address share one count, for example
clients behind a NAT, or all clients behind a load balancer whose forwarding
headers the proxy does not trust. Before, the successful requests of the
other clients cleared the failures of a client with a wrong secret. Now a
client that keeps sending a wrong secret locks out every client at its
address. Behind a load balancer, set `DGP_TRUST_PROXY_HEADERS=true` and
`DGP_TRUSTED_PROXY_CIDRS`, so that each client has its own count.

### Security — A blank bootstrap secret is no credential

`DGP_SECRET_ACCESS_KEY=` (a compose file that substitutes an unset
variable) or `secret_access_key: ''` turned SigV4 on with an empty secret.
Any client that knew the access key id, which the startup log prints, could
sign with the empty secret and act as the bootstrap admin. Now a blank key
id or secret counts as not set, so the proxy refuses to start unless other
credentials or `authentication: none` are configured.

### Security — The coordination bucket is not a copy source

The coordination bucket (`config_sync_bucket`) refused every S3 request
that named it as the request bucket, but CopyObject and UploadPartCopy
accepted it as the copy source. A user with read access on `*` could copy
the synced IAM database, leases and locks into a bucket of their own and
read them. Now a copy from the coordination bucket gets `403 AccessDenied`
for every identity.

### Security — ListMultipartUploads respects the caller's prefixes

A user allowed to list only some prefixes of a bucket, or an anonymous
client on a public prefix, got every in-progress multipart upload of the
bucket from `GET /<bucket>?uploads`, with keys and upload IDs outside their
scope. Now the listing shows only the uploads of keys that the caller may
list, as ListObjects does.

### Fixed — A large copy into an S3 backend keeps the object's metadata

Replication, lifecycle transitions and migrations copy a large plain object
(64 MiB or more by default) in parts. When the destination was an S3 backend
without proxy encryption, the stored copy had no DeltaGlider metadata: the
proxy wrote the metadata only when it created the upload, before it knew
the hashes, and S3 ignores the metadata that the last step sends. The proxy
that made the copy hid this with its cache. Another node, or the same node
after a restart, then saw the copy without its Content-Type and its user
metadata, and with a different ETag. Now the proxy stores the complete
metadata when it creates the upload.

### Fixed — The lifecycle scheduler runs only the rules that are still configured

On each tick the lifecycle scheduler took a copy of the rules and ran the
due ones one after another. One rule can run for hours. When the operator
deleted, disabled or edited a later rule in that time, or turned lifecycle
off, the scheduler still ran that rule as it was in the copy, and it could
delete objects under a rule that no longer existed. Now the scheduler reads
the live configuration again before it runs each rule, and skips a rule that
changed.

### Fixed — A delta copy no longer replaces a reference it could not read

Replication, lifecycle transitions, migrations and the admin copy send a
delta-stored object to its destination as a delta when they can. They read
the reference of the destination first. When that read failed (an S3 `503`
or a timeout), the copy took the failure for "no reference" and wrote the
reference of the source over the live reference of the destination. Every
other delta-stored object in that folder of the destination then could not
be read. Now a failed read makes the copy rebuild the object and store it
the normal way.

### Security — A declarative change to an OAuth provider takes effect at once

In `iam_mode: declarative`, a config apply or a full-IAM YAML import wrote
OAuth provider changes to the IAM database, but the running sign-in flow
kept the providers that it loaded at startup. A provider that the YAML
disabled (for example after an identity provider was compromised) therefore
kept signing users in, admins included, until a restart. A new provider was
not available, and a changed client secret was not used. Now both paths
reload the providers when the reconcile changes one, before the IAM
database is released, so a disabled provider stops at once. A sign-in that
started before its provider was disabled is refused when it returns. The
discovery request to each provider runs after the configuration lock is
released, so S3 listings and configuration reads do not wait for it.

### Fixed — `sync --delete` keeps the remote copies of unreadable local files

`deltaglider_proxy s3 sync <dir> s3://… --delete` walked the local directory
and silently left out every directory that it could not list and every file
that it could not read. The delete step then removed the remote copies of
those files, and the command exited with status 0. When the root directory
itself was unreadable, the command deleted the whole remote prefix. Now the
command prints a warning for each path that it cannot read, keeps the remote
objects at or under such a path, and exits with an error status. The other
deletes still run. A path that `--exclude` leaves out completely (for example
`lost+found` with `--exclude 'lost+found/*'`) is not an error, because no
object under it is synced.

### Fixed — An empty `delimiter=` lists every object

`mc ls --recursive`, `mc mirror`, `rclone --fast-list` and restic send
`delimiter=` with an empty value. On a filesystem backend the proxy then
answered with no objects and one common prefix equal to the request prefix,
because every key contains the empty string. A mirror with `--remove` could
then delete every object at its destination. Now an empty delimiter is no
delimiter, as on AWS S3.

### Fixed — A GET of a key with a leading space serves that key

On an S3 backend, a GET of `shared/ payroll.csv` (with a leading space)
returned the bytes of `shared/payroll.csv`. The proxy read the stored name
of the object from its `dg-original-name` metadata, and the S3 SDK trims the
spaces of every header value that it reads. The IAM check saw only the
requested key, so a user could read an object that a Deny rule protected.
An object that a backend copy made from another key had the same defect,
because the copy keeps the metadata of its source. Now the proxy always
reads a plain object from the requested key. A `.delta` file that was
copied in without its DeltaGlider metadata is still read from its stored
name.

### Security — An IP condition on an admin rule applies to the admin GUI

A Full Access rule (`*` on `*`) with an `aws:SourceIp` condition limited the
S3 requests of its user to that address range. The admin GUI and the admin
API did not read the condition, so they accepted the same user from any
address. Now the condition applies at sign-in and on every later admin
request, as it does on the S3 API. A condition on another key never holds
for an admin request, because an admin request carries only the source
address.

### Fixed — The proxy refuses a change that leaves no credential

You could delete the last IAM user while no bootstrap SigV4 pair and no
`authentication: none` was set. The proxy then refused every S3 request, the
log said that the proxy used a bootstrap credential that did not exist, and
the next restart stopped with "No authentication configured". Now the proxy
refuses (`409`) every change that leaves no credential: the delete of the
last IAM user, the removal of the bootstrap pair, the removal of
`authentication: none` while no IAM user exists, a declarative apply without
`iam_users`, and an IAM restore without users. Create an IAM user or set a
bootstrap pair first. A configuration sync from another instance can still
remove the last user; the proxy then logs a warning and writes the audit
entry `iam_sync_emptied`. In that state the sign-in page now offers the
admin password, which opens **Access → Users**; before, it asked only for
an IAM access key, which nobody had, and a password sign-in handed the
file browser anonymous keys that every request refused.

### Security — Removing the last IAM user or `authentication: none` no longer opens S3 access

The proxy chose what S3 does with an empty IAM user list from the state it
started in, not from the current configuration. Without a bootstrap SigV4
pair, the proxy went to open access when its last IAM user was removed (a
user delete, a declarative apply without `iam_users`, a synced empty IAM
database). This also happened when the proxy had started with
`authentication: none` and you removed that setting later. One `access`
section change in declarative mode that removed every `iam_users` entry and
cleared the bootstrap secret opened S3 access too. In the other direction,
`authentication: none` set at runtime had no effect until a restart.

Now the proxy decides from the current configuration at every change: the
bootstrap SigV4 pair signs S3 requests when it is set, `authentication: none`
gives open access, and otherwise the proxy refuses every S3 request.

### Fixed — A GET survives a backend that stops sending the body (#102)

The S3 SDK retries a GET only until the response headers arrive. When the
backend then stopped sending the body of an object, the stalled-stream
protection ended the read after its grace period (`DGP_S3_STALL_GRACE_SECS`,
20 seconds), and the client got `500 InternalError` after about 22 seconds.
A delta-stored object failed this way most often, because the proxy reads
its reference and its delta before it sends the first byte.

Now the proxy requests the rest of the object again, starting at the first
byte that it did not receive. The new request carries `If-Match` with the
ETag of the first response, so the proxy never joins two versions of an
object. The proxy tries this up to 3 times for each read. The counter
`deltaglider_backend_get_body_resumes_total` on `/_/metrics` counts these
new requests.

### Changed — A transient backend fault answers 503 with Retry-After

A backend that failed while it served a request (a `500`, `502` or `504`
after the SDK's retries, or a body that broke off and did not recover)
answered `500 InternalError`. It now answers `503 ServiceUnavailable` with a
generic message, so the client knows that a retry is safe. Every `503`
answer (`SlowDown` and `ServiceUnavailable`) now carries `Retry-After: 5`;
the sign-in lockout keeps its own wait. The log line
`transient storage fault answered 503, cause: …` names the cause. Before,
the cause of a body that broke off showed only as `streaming error`.

### Changed — A write to a busy bucket says why it is refused

When a re-encryption or a migration made a bucket read-only, an S3 write to
it got `503 SlowDown` with the generic message "Please reduce your request
rate." It now gets the message of the write gate, which names the bucket
and the background job, as a browser form upload already did. The message
of the backend-health `503` no longer starts with `ServiceUnavailable:`; the
error code stays in `<Code>`.

### Security — The Docker image takes the Debian security updates

The image is built on `debian:bookworm-slim`, and the published base image
did not have the Debian fixes for `perl-base` (CVE-2026-13221,
CVE-2026-42496, CVE-2026-8376 and four more) and `libpcre2-8-0`
(CVE-2026-103111) yet. The 2.0.2 image therefore showed 3 critical and 5
high findings in an image scanner. The proxy does not run Perl, but the
build now runs `apt-get upgrade`, so the image has every Debian fix that
exists when it is built.

### Security — Dependency updates

- The Kubernetes operator uses rustls 0.23.45 (RUSTSEC-2026-0285: TLS 1.3
  handshake messages accepted across encryption levels). The operator has
  its own `Cargo.lock`, which the nightly supply-chain check did not read;
  it reads it now.
- The admin UI uses fixed versions of `mermaid`, `dompurify` and its
  build-time packages (npm advisories for `postcss`, `nanoid`,
  `brace-expansion`, `sharp` and others).

### Fixed — The Docker Hub description updates at release again

The release workflow uploads `DOCKERHUB.md` as the repository description
on Docker Hub. The step runs in a container, where its default shell is
`sh`, and `set -o pipefail` failed there. Because the step may fail without
failing the release, nobody saw that the description stayed at its
pre-2.0 text in v2.0.0, v2.0.1 and v2.0.2. The step now runs under bash, and
a test refuses a container step that uses `pipefail` without naming its
shell.

### Fixed — The Docker quick start starts the proxy

The README and the documentation home page gave `docker run -p 9000:9000
beshultd/deltaglider_proxy`. The proxy refuses to start without
credentials, so this command ended with "No authentication configured". The
command now sets `DGP_AUTHENTICATION=none` for a local trial. The upgrade
steps, the Docker Hub tag table, the first tutorial and the compose example
named old versions (2.0.0 and 1.3.0); the release script now stamps them
with each new version.

## v2.0.2 — 2026-10-02

### Changed — Built with Rust 1.99

The release binaries and the Docker image are now compiled with Rust 1.99.0
instead of 1.98.0. The proxy's behaviour does not change. Inside the code,
the storage, lease, lock and event-delivery interfaces now use the
language's own `async fn` support instead of the `async-trait` macro, which
Rust 1.99's linter flagged.

### Fixed — The YAML editor accepts `${env:NAME}` in a non-text field

The proxy gives a whole-value `${env:NAME}` or `${env:NAME:-default}`
reference the type of its field, so `force_path_style: ${env:S3_PATH_STYLE}`
loads as a boolean. The JSON Schema that the admin YAML editor and
`config schema` use still asked for a real boolean, number or list value
there, and so it marked the reference as an error. Every boolean, number and
list-of-choices field in the schema now also accepts a whole reference, and
a plain wrong value is still an error.

## v2.0.1 — 2026-09-28

### Upgrade steps for 2.0.1

2.0.1 needs no upgrade step. Four answers changed, so check scripts that
depend on them:

- A "Config only" backup restore (`mode=config-only`) keeps this instance's
  admin password. Only "Everything, including the admin password"
  (`mode=full`) restores it.
- In `access.iam_mode: declarative`, `POST /_/api/admin/config/declarative-iam-apply`
  answers `403 iam_declarative`. Edit the YAML config and apply it instead.
- A restore that includes the config answers `409 config_file_read_only` when
  the config file is read-only, before anything changes.
- Section validate and PUT responses carry `restart_reasons`, apply and PUT
  responses carry `persist_error` on a failed file write, and `GET /config`
  carries `config_file_path` and `config_file_writable`.

### Fixed — Listing facts keep up with a busy node

Since 2.0 the proxy writes the listing facts of a PUT in the background, in
one task per backend. That task wrote the facts objects of a batch one after
another, so on a node with many writes the queue grew and a LIST showed the
stored size of new objects for longer and longer. Each batch is now written
with up to 32 requests at once, and a key that a batch holds twice is written
once.

### Added — `config lint` warns about a `legacy_key_id` without a `legacy_key`

A backend's decrypt-only shim reads old objects with the retired key in
`legacy_key`. A config with `legacy_key_id` and no `legacy_key` loaded without
a word, but the objects written with that key stayed unreadable. The config
check (at startup, on apply and in `config lint`) now warns about it.

### Fixed — "Add Rule" no longer stores an empty mapping rule

On **Access → External authentication**, **Add Rule** stored a new, empty
group mapping rule on the server at once. If you left the page without
saving, the empty rule stayed. The new rule is now a draft in the page: the
proxy stores it when you click **Save Rules**, and **Save Rules** refuses a
new rule with no pattern.

### Fixed — The permission editor shows every condition of a rule

The permission editor has inputs only for a list prefix (`StringLike` on
`s3:prefix`) and an IP restriction (`IpAddress` on `aws:SourceIp`). A rule
with other conditions, such as `StringNotLike` or `NotIpAddress` from the API
or YAML, showed empty filters, so you could not see what the rule does. The
editor now lists those conditions read-only under **Other conditions**, and an
edit of the rule keeps them.

### Fixed — The IAM mode card says why it cannot switch to declarative

On **Access → Credentials & mode**, the **Declarative** option asked for
confirmation and then failed, because the proxy refuses a switch to
`declarative` while the YAML has no users or groups: it would empty the user
database. The page never sends users, so the switch always failed. The option
is now disabled while the YAML has no users, groups or providers, and it says
to apply a full YAML document instead, with a link to "How to manage IAM as
code".

### Fixed — A running job's progress is readable in the Jobs table

In the Jobs table, the progress meter of a running migration took no width
in its Status cell, so it showed only "run…". The meter now fills the
column and shows its track and its label, for example "running · 12 copied".

### Fixed — A replication rule made in the admin UI gets the server defaults

A new replication rule in the admin UI started with the exclude glob `.dg/*`
and an interval of 15 minutes. A rule written in YAML gets `.deltaglider/**`
and 24 hours. So a rule made in the UI did not exclude the config-sync prefix.
The UI now starts a rule with the same defaults as YAML. The defaults of the
replication scheduler lease (`lease_ttl` 300s, `heartbeat_interval` 60s) are
also the server defaults now.

### Fixed — The key panel says where a generated AES key is stored

When the admin UI generates a proxy-side AES key, the proxy writes it in plain
text into the config file. The panel did not say so. It now says it, and it
names the environment variable (for example
`DGP_BACKEND_HETZNER_FSN1_ENCRYPTION_KEY`) that keeps the key out of the file.

### Fixed — The encryption editor names the re-encrypt job

When you turn on proxy-side AES encryption, the editor said that old objects
stay as they are until you upload them again. It now also says that the proxy
offers a re-encrypt job after you apply, and that **Re-encrypt existing
objects** on a bucket in **Storage → Buckets** starts it later.

### Fixed — The replication rule's Enabled help names the real switch

The help of a replication rule's **Enabled** switch said that "the global
scheduler" must also be on, but no control in the admin UI sets it. The help
now says that the rule runs on its own only while
`storage.replication.enabled` is on, that it is on by default, and that only
YAML sets it.

### Fixed — IAM hints point at the real backup button

The section YAML preview of **Access** and the banner on the IAM pages sent
you to "Avatar menu → Backup" and to "Full Backup". Neither exists. They now
name **Download backup** on **System → System**.

### Fixed — The "Enable delivery" help says which events delivery sends later

The help of **Enable delivery** said that the proxy keeps no events while
delivery is off. With replication on, the proxy keeps each event until
event-driven replication reads it, so turning delivery on also sends the events
that are still in the event log. The help text and the event outbox reference
now say so.

### Fixed — "Restart required" names the settings that need a restart

The server and the admin UI did not agree about which settings need a
restart. A change of the reference cache size answered "restart required",
but the proxy rebuilds its caches at once when you apply a new size. The UI
also marked **Codec concurrency** as restart-only, but it applies at once as
well. A change of `blocking_threads` needs a restart, because the proxy sizes
that thread pool at startup, but the server did not say so. Now the server and
the UI mark the same four settings: `listen_addr`, the TLS settings,
`blocking_threads` and `config_sync_bucket`.

### Fixed — The review dialog is no longer under the unsaved-changes bar

The unsaved-changes bar sits over the Jobs drawer, so that a rule that you edit
in the drawer stays easy to apply. It also sat over the "Review & apply"
dialog, and it hid the bottom of that dialog. Dialogs now sit over the bar.

### Fixed — The Jobs row says why a lifecycle rule cannot run now

The proxy refuses "Run now" on a lifecycle rule that is disabled or paused, and
on every lifecycle rule while "Run lifecycle rules on schedule" is off. The Jobs
row hid the button without a reason. It now shows "Run now" disabled, and its
title says what to turn on first. Replication keeps "Run once" for a disabled
or paused rule, because the proxy runs that rule one time.

### Fixed — A refused lifecycle "Run now" names the GUI switch

When lifecycle is off, "Run now" on a lifecycle rule is refused. The message
named only the YAML key `storage.lifecycle.enabled`. It now also says to turn
on "Run lifecycle rules on schedule" on the Jobs page. The message for a
disabled rule now names the rule's Enabled switch as well as `enabled: true`
in YAML.

### Fixed — The YAML import says when the config file is read-only

When `POST /_/api/admin/config/apply` worked in the running proxy but could not
write the config file, the "Import configuration from YAML" dialog showed a
generic error. The response now carries `persist_error`, and the dialog says
"Applied to the running proxy, but the config file is read-only, so this
change is lost at the next restart. Export the YAML and update your
deployment."

### Changed — A "Config only" restore keeps the admin password

A backup restore with `mode=config-only` also replaced the admin password of
the instance with the one in the backup. That did not match the name of the
mode, and "Everything, including the admin password" (`mode=full`) exists for
that purpose. A config-only restore now keeps the admin password of this
instance. Only `mode=full` restores the admin password.

### Fixed — A read-only config file is visible in the admin GUI

Docker Compose (`:ro`), the Helm chart and the operator mount the config file
read-only. A section apply then worked in the running proxy, but the proxy
could not write the file, so the change was lost at the next restart, and a
setting that needs a restart never took effect. The GUI showed only "Apply
failed". Now:

- `GET /_/api/admin/config` reports `config_file_path` and
  `config_file_writable`, and the admin GUI shows a banner while the file is
  read-only.
- A section apply that works in memory but cannot write the file answers
  with `persist_error` (still HTTP 500 and `ok: true`). The GUI says "Applied
  to the running proxy, but the config file is read-only, so this change is
  lost at the next restart. Export the YAML and update your deployment."
- A backup restore that includes the config is refused with `409` before it
  changes anything, with a message that says the config file is read-only.
  A restore of users and groups only still works.

### Fixed — The Apply dialog names the fields that need a restart

The "Restart required" banner always named `listen_addr` and `cache_size_mb`,
but a change to TLS or to the sync bucket also needs a restart. The section
validate and apply responses now carry `restart_reasons`, one line for each
changed field that needs a restart, and the banner lists them.

### Fixed — The TLS and backup-restore help texts match what the proxy does

The help of **Enable TLS** said that TLS needs a certificate path and a key
path. When both paths are empty, the proxy makes a self-signed certificate at
startup, and the help now says so. In the **Restore backup** dialog, the help
of "Everything, including the admin password" said that the restore fails
when the admin password of the backup does not match. The restore takes the
admin password of the backup instead, unless `DGP_BOOTSTRAP_PASSWORD_HASH`
sets it. The help of "Config only" now says that it also restores the admin
password.

### Fixed — The full-IAM YAML import is refused in declarative mode

In `access.iam_mode: declarative` the YAML config owns IAM, but
`POST /_/api/admin/config/declarative-iam-apply` still reconciled the database
from an uploaded file. The database then differed from the config file until
the next config apply undid the import without a word. The import now gets
`403 iam_declarative`, like the other IAM changes, and the account menu item
"Import full IAM (YAML)" is disabled with a title that says why. The dry run
(`declarative-iam-validate`) stays open.

### Fixed — Quota and object size units say GiB and MiB

The bucket Quota field said "GB", but it converts with 1024³ bytes, which is a
GiB. The field, the quota chip on the bucket card, the upload page's refusal
message and the server's `Bucket quota exceeded` message now say GiB, MiB and
KiB. The object size limit field is now "Maximum object size (MiB)" for the
same reason. The stored values do not change: `quota_bytes` and
`max_object_size` stay in bytes.

### Fixed — The Sync bucket help describes the merge

The help text of the Sync bucket field said that "the most recently saved copy
wins". The sync is a three-way merge by name, so edits from two instances both
survive. The help now says so, and says that only a field that two instances
change goes to the newer change.

### Fixed — The Jobs page can turn the lifecycle scheduler on

No admin GUI control set `storage.lifecycle.enabled`, and its default is off.
An operator who used only the GUI could not make a lifecycle rule run. The
Jobs page now has the switch "Run lifecycle rules on schedule". It applies
through the same review-and-apply step as the lifecycle rules.

## v2.0.0 — 2026-09-27

### Upgrade steps for 2.0.0 (read before you upgrade)

2.0.0 is a major release because some changes stop a setup that worked on
1.19. Do these steps before you start the new version:

1. **Back up** `deltaglider_config.db` together with `deltaglider_config.db.key`.
   The config DB schema moves from v24 to v29 on the first start, and a
   downgrade to 1.19 is not supported.
2. **Reverse proxies:** if you set `DGP_TRUST_PROXY_HEADERS=true`, also set
   `DGP_TRUSTED_PROXY_CIDRS` to the networks of your proxies or load balancers.
   Without it, the proxy refuses to start.
3. **Several instances with `config_sync_bucket`:** set the same
   `DGP_CONFIG_DB_KEY` on every instance, and follow the rollout steps in
   "The IAM database has its own encryption key" below. Every S3 backend that
   holds client-writable buckets must support conditional writes, or the
   proxy refuses to start. A bucket migrate is refused (`409`) while a sync
   bucket is set.
4. **Kubernetes operator:** apply the new `operator/deploy/crd.yaml` before you
   upgrade the operator to 0.3.0.
5. **Scripts and monitoring:** check the "Changed" entries below. The ones
   that most often need an edit:
   - A missing config DB answers `503` (was `404`) on every admin endpoint.
   - `POST /config/validate` refuses what `/config/apply` refuses.
   - `config lint` exits non-zero on an empty file and on an unknown key.
   - The default log level is `info` (was `debug`).
   - ListObjectsV2 continuation tokens are opaque (`dg1.` prefix).
   - Delta objects larger than 16 MiB use the spool directory, so
     `DGP_SPOOL_DIR` must be writable.
6. **License terms:** the 15 TB free grant now counts every stored copy
   that DeltaGlider writes (replicas and archives included), across your
   whole organization, as a monthly average. Check your footprint in the
   admin dashboard. See "licensing: the free grant and the plans are per
   organization" below.

### Changed — licensing: the free grant and the plans are per organization

The Additional Use Grant in `LICENSE` is rewritten for 2.0.0. The free
limit stays at 15 TB, and the grant now says exactly what it measures:

- **Per organization.** The limit applies to your organization as a whole:
  you, together with every entity that you control, that controls you, or
  that is under common control with you. The Commercial plan ($5k/year) is
  also per organization, not per deployment, and it covers any number of
  instances, clusters, and regions.
- **Every stored copy counts.** The stored footprint counts every copy that
  DeltaGlider writes, after compression: primary data, replicas, archives,
  and reference and metadata objects. Copies that your storage provider
  keeps for its own redundancy do not count.
- **Monthly average.** The footprint is the average, over a calendar month,
  of one measurement a day, so a short spike does not push you over.
- **Enterprise tier.** Above 1 PB, or when you need custom terms, the
  Enterprise plan applies. It has no fixed price.
- **OEM for embedding.** Offering DeltaGlider as a hosted, managed, or
  multi-tenant service, or shipping it inside a commercial product or
  appliance, needs an OEM license. Running DeltaGlider for one customer, in
  infrastructure that the customer controls, is that customer's own use.

Older releases keep their terms: releases up to v1.17.0 stay GPL-3.0, and
v1.18.x and v1.19.x keep the grant text that they shipped with. Every
release still becomes Apache-2.0 two years after it ships. See
[deltaglider.com/pricing](https://deltaglider.com/pricing/).

### Fixed — The first-run banner no longer ties the password to the IAM database

Without a TTY, the first-run banner said that a password change in the admin
GUI "keeps the IAM database readable", and that `--set-bootstrap-password`
works only before an IAM user exists. Since the IAM database has its own key,
both statements are false. The banner now says that the database key is
`DGP_CONFIG_DB_KEY` or the key file next to the database. The error for a
`config_sync_bucket` without `DGP_CONFIG_DB_KEY` also names the key that the
local database has (its key file, or the bootstrap password hash for a
database from before 2.0).

### Fixed — `--verbose` lasts after the config file loads

`--verbose` set the `trace` level only until the config file loaded. The
config always holds a log level (the default when the file sets none), and
startup applied it over the flag. Now `--verbose` stays in effect unless
`RUST_LOG`, `DGP_LOG_LEVEL` or a `log_level` that the file sets says
otherwise. A file `log_level` equal to the default counts as not set.

### Fixed — `DGP_REPLICATION_TRANSFERS` and `DGP_UPLOAD_CONCURRENCY` change a replication run

A replication run takes its concurrency from `storage.replication.transfers`
and `storage.replication.upload_concurrency`. These fields always have a
value, so the two variables had no effect on a replication run:
`DGP_REPLICATION_TRANSFERS` had no effect at all. Now each variable overrides
its field, as every other `DGP_*` variable overrides the file.

### Added — The docs are easy to give to an LLM

The documentation website publishes `/llms.txt` (an index of every page in the
llmstxt.org format) and `/llms-full.txt` (all pages in one file). Every page is
also plain markdown at its URL plus `.md`, for example
`/docs/reference/configuration.md`. Each page has a "Copy page" button that
copies its markdown, and "Open in ChatGPT" and "Open in Claude" links. The docs
inside the product also have a "Copy page" button; they do not link to outside
services.

### Fixed — A refused `/config/validate` keeps the warnings of `/config/apply`

When the secret preservation, the config check, or a lifecycle/replication
rule gate refused a document, `/config/apply` returned the parse-time warnings
of the document, but `/config/validate` returned none. Now `/config/validate`
returns the same warnings as `/config/apply`.

### Changed — A multipart upload that tries no delta keeps its parts in the spool

A client multipart upload kept its parts in memory until it held more than
64 MiB (`DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES`), also when the upload was
certain to be stored as a plain object: a key that is not delta-eligible, the
`dg-no-delta: true` hint, or a bucket with compression disabled. Such an
upload never needs its parts in one buffer, so now CreateMultipartUpload
sends its parts to relay files in `DGP_SPOOL_DIR` from the first part. These
parts count against `DGP_SPOOL_MAX_BYTES` and
`DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES`.

### Fixed — A multipart upload that tries no delta is not assembled in memory

CompleteMultipartUpload assembled the parts of a delta-eligible key into one
buffer for the delta decision, also when the upload carried the
`dg-no-delta: true` hint or went to a bucket with compression disabled. Such
an upload is always stored as a plain object, so now the proxy stores it from
the parts, as it does for a key that is not delta-eligible.

### Fixed — `--no-delta` stores the object as a plain object

The `--no-delta` flag of `s3 cp`, `s3 sync` and `s3 migrate` added the user
metadata `dg-no-delta: true`, but the engine did not read it, so a
delta-eligible file was still delta-encoded, and the hint was stored with the
object. Now the engine stores an object that carries this hint as a plain
(passthrough) object and does not store the hint. The proxy reads the same
hint from an S3 client as `x-amz-meta-dg-no-delta: true`.

### Changed — Requests no longer read environment variables

Some request handlers read `DGP_*` variables from the process environment on
every request, for example the spool threshold, the codec timeouts, the
`/_/ready` probe settings and `DGP_DEBUG_HEADERS`. Now the server reads these
variables once for each config snapshot, at startup and at every admin apply,
and a request uses the values of that snapshot. The names and the defaults do
not change. The environment of a running process does not change, so nothing
changes for an operator: a changed variable still takes effect after a
restart. `GET /_/api/admin/config` now shows the rate limits, the session TTL
and the multipart upload cap that the running server uses.

### Changed — The `DGP_TEST_*` hooks work only in debug builds

The integration tests set `DGP_TEST_*` variables on the proxy that they
start, to hold a window open or to fail a step on purpose. A release binary
now ignores these variables, so a variable that an operator sets by mistake
cannot slow down or break a production proxy. The startup warning still names
every such variable that is set.

### Fixed — Backend, bucket-route and rule writes use the config write pipeline

Adding or deleting a backend, routing a new bucket to a backend
(`POST /_/api/admin/buckets`) and deleting a replication or lifecycle rule
wrote the config file by hand. They skipped the checks, the environment
re-apply and the refresh of the public-prefix and admission snapshots that
every other config write runs. Now they run the same pipeline, so they are
checked, applied and audited like any other config write. The responses do
not change.

### Fixed — A full backup of a declarative-IAM instance restores onto a fresh one

The backup's `config.yaml` has the secret access keys of the users in
`access.iam_users` redacted, and `secrets.json` did not hold them. So a restore
onto a fresh instance failed with "user … has an empty secret_access_key". Now
`secrets.json` holds these keys (and the client secrets of declarative OIDC
providers), and the restore puts them back into the configuration. A key that
is a `${env:NAME}` reference stays a reference.

### Fixed — A ZIP download stops reading when the client goes away

The admin ZIP download noticed a closed connection only when it sent the next
bytes. While it skipped objects that it could not open, or while it waited
for a slow backend, it sent nothing, so it continued to open and read the
selected objects for nobody. Now it stops as soon as the client is gone.

### Changed — A missing config DB answers 503 on every admin endpoint

When an instance has no config DB open, the IAM, group, external-auth,
backup, declarative-IAM and maintenance-job endpoints answered
`404 config DB not available` (maintenance: `config DB unavailable`). A
`404` says that the resource does not exist, but here the service that holds
it is not available. Now every such endpoint answers `503` with the message
`config DB not available`.

### Changed — Delta objects larger than 16 MiB use the spool by default

`DGP_SPOOL_THRESHOLD_BYTES` defaulted to `max_object_size` (100 MiB). No
object is larger than that, so the spool paths never ran under the default
config: a delta GET reconstructed the whole object in memory, every range
request of a delta object reconstructed it again, and a delta-eligible
upload was encoded in memory. The default is now 16 MiB, or
`max_object_size` when that is smaller. A delta object larger than this
reconstructs to a spool file in `DGP_SPOOL_DIR`, its range requests share one
reconstruction, and an upload larger than this is encoded from a spool file.
To keep the old behaviour, set `DGP_SPOOL_THRESHOLD_BYTES` to
`max_object_size`.

### Changed — The document validate runs the same checks as the apply

`POST /_/api/admin/config/validate` skipped two steps of
`POST /_/api/admin/config/apply`. It accepted a document that changes
`bootstrap_password_hash`, which the apply refuses with 403. It also did not
carry the env references of the running config into the document, so it
warned that secrets are "saved to the config file as the reference", and the
apply does not give these warnings. Now the validate refuses a hash change
with the same 403, and it gives only the warnings that the apply gives.

### Added — A LIST says how many entries show their stored size

On an S3 backend, a listing reports the original size of a delta or
ciphertext object from the listing facts under `.dg/facts/`. An entry
without facts (an object stored before the index existed, or restored from
a backend version) shows its stored size until a download or a `HEAD`
request writes its facts. The new metric
`deltaglider_listing_facts_misses_total` counts such entries, and with
`DGP_DEBUG_HEADERS=true` every LIST response carries
`x-deltaglider-listing-facts-misses` with the count for its page. The
versioning page now says how backend versioning interacts with the
listing facts.

### Fixed — The multipart `ObjectCreated` event carries the object size

The `ObjectCreated` event of a CompleteMultipartUpload had no
`content_length`, which the event of a PutObject has. Now both events come
from one builder and carry the same fields (`content_length`,
`storage_type`, `etag`). The quota gate and the write lock of a multipart
completion now use the same helper as the other client writes.

### Fixed — The streaming PUT removes a baseline that no delta uses

A delta-eligible PUT above the spool threshold (and every replication,
lifecycle or migrate copy of such an object) makes its body the baseline of
a new deltaspace. When the delta then lost the ratio, or the store failed
(for example a `503 SlowDown` because every codec slot was busy), the
streaming PUT kept that baseline, and the next PUT to the prefix encoded
against bytes that no object needs. Now both PUT paths use one decision and
one commit: a baseline that this PUT created stays only when the PUT
commits a delta against it, and is removed under the same deltaspace lock
otherwise. The usage counter no longer counts the bytes of a removed
baseline (the buffered PUT counted them). A streaming passthrough PUT no
longer stores the body MD5 as a multipart ETag; the ETag on the wire is the
same.

### Added — One lease setting for background jobs

`advanced.jobs.lease_ttl` and `advanced.jobs.heartbeat_interval` set the
lease of maintenance jobs, lifecycle rules, parity audits and rule deletes.
Before, each of these had a fixed lease in the code. When the fields are
unset, each job kind keeps its old values (maintenance 60s/20s, lifecycle
5m/60s, parity audit 30m/10m, rule delete 60s). Replication keeps its own
`storage.replication.lease_ttl`.

### Fixed — A graceful stop keeps the write gate of a maintenance job

When the proxy stopped (`SIGTERM`) during a maintenance job, it put the job
back to `queued` but opened its write gate. So a client write in the last
seconds of the process could reach a bucket that a migrate had already
copied, and the resumed job did not copy it again. Now the gate follows the
job rows: it stays armed while a job is active, and it opens when the job
settles, when a migrate passes its flip, or when a migrate unwinds before
its flip.

### Fixed — A routed bucket and its alias share one deltaspace lock

The per-deltaspace lock (in one process and across instances) was keyed by
the bare bucket name for a bucket that routes to a backend without a
`real_bucket` alias, but by `backend` and real bucket name for an alias.
So a bucket and an alias of it, which store into the same real bucket,
took two different locks for one `reference.bin`. Now every routed bucket
is keyed by its backend and its real bucket name.

This changes the name of the cross-instance lock object of such a bucket.
So that the nodes of the previous release and the nodes of this release
exclude each other during a rolling upgrade, this release takes both lock
objects, the old one first, and releases them in reverse order. The next
release takes only the new lock object. Upgrade every node to this release
before you upgrade any node to the next one.

### Changed — ListObjectsV2 continuation tokens are opaque

`NextContinuationToken` was the raw key of the last entry. With
`encoding-type=url`, the proxy encoded `<Key>` but not the token, so a key
with a control character made the XML response ill-formed. Now the token is
`dg1.` followed by the base64url form of the key. S3 tokens are opaque, so a
client that sends the token back unchanged sees no difference. A client that
reads the key out of the token must stop doing so. A token in the old raw
form is still accepted in this release, so a listing that spans the upgrade
goes on; a later release refuses it. Each such request adds one to the new
counter `deltaglider_list_legacy_continuation_tokens_total` and writes an
info log line, so you can see whether a client still sends the old form.

### Changed — The `s3` verbs stream large objects

`s3 cp`, `s3 sync`, and `s3 migrate` read every object whole into memory and
stored it with the buffered engine path. That path refuses any object above
`max_object_size` (100 MiB by default), also a file that is never
delta-encoded. Now an object above 8 MiB moves through a spool file or a
stream, so memory use stays bounded. `--max-object-size-mb` now limits only
delta-eligible objects; other files are limited by
`max_passthrough_object_size`. A failed download no longer leaves a truncated
file, and `s3 verify` hashes the object while it reads it.

### Fixed — A metadata rewrite on S3 keeps the ACL and the Object Lock settings

The `backfill-metadata` job and the other metadata rewrites on an S3 backend
copy the object onto itself. A copy does not carry the object's ACL, its
retention period or its legal hold, so a backfilled object lost them. Now
the proxy reads the object's ACL and sends the same grants on the copy, and
it sends the retention (when it has not ended) and a legal hold that is on.
The S3 API reference now also says that `PutObject`, `CopyObject` and
`CreateMultipartUpload` ignore the `x-amz-acl`, `x-amz-grant-*` and
`x-amz-object-lock-*` headers, and a test holds the three to the same
answer.

### Fixed — CopyObject streams a large source through the spool

CopyObject read the whole source object into memory before it stored the
copy, up to `max_object_size` per request. Now a source larger than the
spool threshold (`DGP_SPOOL_THRESHOLD_BYTES`) streams into a spool file on
the spool budget, and the copy is stored from that file. The answer is the
same as before. A source that grows during the copy answers `503 SlowDown`,
and the retry copies the new object.

### Changed — Copies decide retries on the error type, not its text

Replication, lifecycle transitions, migrate, re-encrypt and the admin bulk
copy decided whether to retry a failed object copy by searching the error
text for words such as `timeout` or `status=503`. Now the backend error
carries its class from where it happens, so a key such as `SlowDown-q3.pdf`
cannot change the decision. One answer is now retried that was not before:
a proxy that has no free delta codec slot. The failure rows show the same
text as before.

### Fixed — OIDC Test Connection tests the form, also before the first save

Test Connection tested only the saved provider, so an operator had to save
a change before the proxy could test it, and the create form had no test
button. `POST /_/api/admin/ext-auth/providers/:id/test` now takes an
optional JSON body with the form fields, which replace the saved values for
that test only; a blank `client_secret` keeps the saved secret. The new
`POST /_/api/admin/ext-auth/providers/test` tests a provider that is not
saved yet. A provider without a client ID or an issuer URL is now a failed
test (`200` with `success: false`) instead of an empty `400`. Test
Connection also works in declarative IAM mode now: it saves nothing, so
the declarative gate no longer refuses it with `403`.

### Fixed — A failed full-backup restore changes nothing

A full-backup restore applied the configuration, then the secrets, then the
IAM state. When the IAM step failed, the configuration and the admin
password of the backup stayed live, although the documentation called the
restore atomic. The proxy now records the running configuration, the admin
password and the IAM database before the first step, and puts them back when
a later step fails. The OAuth client secrets of `secrets.json` are now
written after the IAM step, and the live OAuth providers pick them up
without a restart.

### Fixed — A usage Refresh keeps the writes that land during its scan

`POST /_/api/admin/usage/refresh` replaced the bucket counter with the scan
result and dropped every PUT and DELETE that arrived while the scan ran, so
the counter of a busy bucket was wrong right after a Refresh. The counter now
records the writes from the start of the scan and adds them to the scan
result.

### Changed — `config lint` refuses an empty file

`config lint` now runs the same validation step as
`POST /_/api/admin/config/validate`. An empty or whitespace-only file was
accepted, because it parses to the default config, but the admin API refuses
it because an apply would reset every field. Now lint refuses it too, with
exit code 4.

### Changed — The default log level is info

Without `RUST_LOG`, `DGP_LOG_LEVEL` or `advanced.log_level`, the proxy used
the filter `deltaglider_proxy=debug,tower_http=debug`, which logs every
request. The default is now `deltaglider_proxy=info,tower_http=info`. To get
the old output, set `advanced.log_level` or `DGP_LOG_LEVEL` to the debug
filter.

### Changed — The open-access banner says that signatures are still checked

With `authentication: none`, the proxy still checks the signature of a
signed request, with the access key as the secret. The startup banner now
says so, and names the `403 SignatureDoesNotMatch` that a real key pair
gets. The security-model page no longer says that open mode skips the
signature check.

### Fixed — Form POST and admin bulk copy take the object write lock

A browser form POST and an admin bulk copy stored without the per-object
write lock that PutObject and CompleteMultipartUpload take. So they could
land between the check and the store of a conditional write
(`If-None-Match: *`) of the same key. Now every client write of a body
takes the lock, and a form POST also honours its `If-Match` and
`If-None-Match` request headers the way PutObject does (`412
PreconditionFailed`, `404 NoSuchKey`, `501 NotImplemented`).

### Changed — A filtered LIST reads at most 50 backend pages

A LIST whose policy the proxy cannot narrow to prefixes (an `Allow` on the
whole bucket with `Deny` exceptions) could read 10,000 backend pages for one
request. Now it reads at most 50, and then answers `400 InvalidRequest`
("use a narrower prefix") as before. The limit is the new setting
`advanced.filtered_list_max_engine_pages` (`DGP_FILTERED_LIST_MAX_ENGINE_PAGES`).

### Changed — Range reads of a large delta object decode it once

Each range GET of a delta object above the spool threshold reconstructed
the whole object, so a parallel downloader that read a multi-GB object in
many ranges paid one full decode per range. Now the verified reconstruction
stays in the spool for `advanced.range_spool_ttl_secs` (default 60 s,
`DGP_RANGE_SPOOL_TTL_SECS`, `0` turns it off), and a range that arrives
during the decode waits for it. The cached file counts against the spool
budget and is deleted first when the budget is short.

### Changed — A GET on S3 sends one HEAD fewer

The encryption layer, which wraps every backend, sent its own HEAD before
each object read to learn whether the object was encrypted. Now it reads
the encryption markers from the headers of the GET response itself. A GET
of a passthrough object, a delta or a reference costs one backend request
less.

### Changed — An S3 upload no longer waits for its listing facts

Each upload of a delta or of a proxy-encrypted object on an S3 backend sent
three more requests before it answered: the listing-facts index object, a
LIST of the older index objects of the key, and their delete. Now the index
object is written in the background, and the periodic facts cleanup deletes
the stale ones. For a short time after an upload, another instance can list
the stored size of the object.

### Changed — A migrate is refused on a multi-instance deployment

The migrate flip changed the routing of the instance that ran the job only,
and config sync does not carry routing. The other instances kept writing
to the source, and the cleanup deleted those writes. Now
`POST /_/api/admin/buckets/:bucket/migrate` answers `409 Conflict` while
`config_sync_bucket` is set. Move a bucket on a single instance.

### Fixed — One failed lease renewal no longer stops a replication run

The replication run and the parity audit read any error of a lease renewal
(one S3 or DB error that outlasted the lease's own retries) as a lost
lease, and stopped. The maintenance keeper instead retried a DB error
forever. Every job kind now uses one rule: a refused renewal stops the run,
and an error is retried while the next retry still lands before the lease
expires. Counting, verify and the mirror prune of a maintenance job also
stop at a graceful shutdown between objects now, like the other phases, so
the job goes back to the queue with its cursor.

### Fixed — A maintenance job keeps its write gate through a DB error

The per-object lease renewal read a config DB error as a lost lease. The job
stopped, and the write gate on its bucket opened while the job was still
active, so writes could race a migrate copy. Now a DB error is retried, and
a job that loses its lease keeps the gate for as long as its row is active.

### Fixed — A migrate cleanup that stops never fails the migration

When the source-cleanup route could not be staged, or the bucket no longer
routed to the target, the job settled `failed` although the bucket already
lived on the new backend. Now it settles `completed_with_errors` with a note.
The audit entry also names that status instead of `completed`. A cancel in
the cleanup is checked every 20 objects, like the other phases.

### Fixed — A replication run that dies releases its lease

A replication run that panicked or was dropped left its lease renewed by a
detached heartbeat, so run-now, the scheduler and rule delete were refused
until a restart. Now the run releases the lease on every exit. With a
coordination bucket, a run also stops renewing its S3 lease on every listing
page: only the heartbeat renews it, which removes two coordination-bucket
requests for each listed directory.

### Fixed — Two live instances with one node id no longer steal each other's replication lease

An instance took back a live replication lease at once when the lease
carried its node id and another process id, so that a restarted instance
did not wait for the lease to expire. Two live instances with the same
node id (docker `--network host` gives both the host name, or a shared
`DGP_NODE_ID`) therefore took the lease from each other on every tick, and
each run stopped when its lease was lost. Now the instance records its
process id in `boot-id` next to the config database, and it takes back a
live lease only when its previous process wrote it.

### Fixed — An OAuth login on two instances is not a sync conflict

Every OAuth login rewrote `last_login` and `raw_claims` and uploaded the
whole config DB. When one identity logged in on two instances between two
polls, the merge saw a column changed on both sides, wrote an
`iam_sync_conflict` audit entry, and often had a CAS conflict on the
upload. Now the merge does not compare these two columns and keeps the
newer login with its claims. A login that changes only these columns no
longer uploads the DB: they travel with the next real change.

### Added — The config sync state is visible

A merge that failed or that refused a copy was only a log line every 5
minutes, so the IAM of two instances could diverge for days without a
sign. Now `GET /_/api/admin/config/sync` shows the state of the sync on
one instance: the last good pull and upload, the last errors, a parked
upload, and the merge base. The gauge `deltaglider_config_sync_healthy` on
`/_/metrics` is `0` while the sync fails. `POST
/_/api/admin/config/sync-now` answers `409` with the reason when it
downloaded a copy but did not merge it (it answered `200` before).

### Fixed — A peer with a slow clock no longer stops the IAM sync

The config DB sync refused a downloaded copy as a rollback when one of its
rows was more than five minutes older than the last synced copy. Row ages
come from the clock of each writer, so an instance whose clock ran more
than five minutes behind a peer made every later copy look old. The peer
then refused all changes from it, every 5 minutes, until an operator
stepped in. Now every upload carries a `sync_generation` (config DB schema
v29, additive), and a copy is a rollback only when its generation is lower
than the generation of the last synced copy. A copy from a peer on an older
release has no generation and keeps the old rule. During a rolling upgrade,
an instance on the older release does not merge copies from upgraded
instances until it is upgraded too, as with every schema change.

### Fixed — A password change no longer makes open config editors conflict

The version of the config document included the bootstrap password
hash. After a password change, the next apply from every open browser
tab answered `409 Conflict`, although no config field changed. Now the
version leaves the hash out.

### Fixed — The field-level config PUT refuses a bucket policy that the loader refuses

`PUT /_/api/admin/config` stored a bucket policy that could not be
normalized, for example `public: true` beside non-empty
`public_prefixes`, with only a warning. The YAML loader, the section PUT
and the document apply refuse that policy. Now the field-level PUT
answers `400` with the reason, and nothing changes.

### Fixed — An unknown key in a flat config file is named

A flat-shape config file ignored a root key that it did not know, so a
typo such as `cache_size_mbb: 5` loaded as the default, with no message.
Now the proxy logs a warning that names the key, and `config lint` refuses
the file with exit code 4, the same answer as for an unknown key in the
sectioned shape. The proxy still loads the file, so an existing file keeps
working.

### Docs — Every environment variable is in the configuration reference

Eleven `DGP_*` variables that the proxy reads had no row in the
configuration reference, for example `DGP_CODEC_STALL_SECS` and
`DGP_CONFIG_SYNC_KEY`. Now they have one, and a unit test fails when a
registered variable has no row. `--show-env` now gives the right default
for `DGP_MAX_TOTAL_MULTIPART_BYTES`.

### Fixed — A commented-out `${env:NAME}` line no longer stops the proxy

The proxy expanded `${env:NAME}` references in comment lines too, so a
commented-out template line with an unset variable failed the load.
Now a line whose first character other than a space is `#` is left as
it is.

### Fixed — Config responses never show the value of an env reference

The admin API resolves a `${env:NAME}` reference that the boot config
file already uses. When an admin typed such a reference into a plain
text field, for example a bucket `alias`, the validation warnings and
the Apply-dialog diff showed the resolved value, which can be a backend
secret. Now every config write and validate response shows the
`${env:NAME}` reference instead of the value.

### Fixed — `config lint` refuses what an apply refuses

`config lint` passed a file with two replication rules of the same name,
or a rule that copies into its own source, while `/config/apply` and
`/config/validate` refuse that file. Now lint runs the same replication
check and exits with code `6`.

### Fixed — `config schema` describes the sectioned config file

`config schema`, `config defaults` and `GET /_/api/admin/config/defaults`
described the old flat shape, with keys such as `listen_addr` at the
root. The export, the saved file and every doc example use the
sectioned shape, so a YAML editor fed this schema flagged every
canonical file. Now the schema has the four sections at the root.

### Fixed — Every file that `--init` writes starts the proxy

The default answer to "Enable SigV4 authentication?" (no) wrote a file
with no credentials and no `authentication` setting, and the proxy
refused to start with it. Now a "no" writes `authentication: none`, for
development only. A "yes" with empty key prompts generates the pair.

### Fixed — Unsaved-change markers compare against the right file

The admin GUI marks a field as unsaved when the running value differs
from the config file. The proxy read the file from the search path at
each request, not the file that it saves to. With `--config`, it could
compare against a different file, or report nothing. Now it compares
against the file that an apply writes.

### Fixed — A refused config apply leaves the running engine unchanged

A config apply that changed a storage setting, such as
`max_object_size`, and that the proxy then refused, for example because
it removed the bootstrap SigV4 pair, answered "no state changed". But the
proxy installed the new engine before the refusal, so the new limit
served requests while the config still showed the old one. Now every
check runs first, and the new engine goes live as the last step.

### Changed — A ranged part copy of a stored-as-is object reads only its range

`UploadPartCopy` read the whole source object into memory for each part,
and then cut the part out of it. An SDK managed copy sends one request per
part, so one copy of a 100 MiB object held about 1 GiB with ten parallel
parts. Now a ranged part of an object that is stored as-is (not as a
delta) reads only that range, from the version that the copy-source
conditions checked. The part, not the whole source, must fit
`max_object_size`, so such a source can be larger than that limit. A
delta-compressed source is still read whole.

### Fixed — Oversized metadata answers `MetadataTooLarge` on every path

A browser form upload with user metadata over 2 KB, and a write whose stored
metadata does not fit the filesystem backend's extended attribute, answered
`400 InvalidArgument`. A `PutObject` answered `400 MetadataTooLarge`. Now
every path answers `400 MetadataTooLarge` with the same message.

### Fixed — Retried multipart completions answer the right error

A CompleteMultipartUpload for an upload that was already completed, with
another part list, answered `400 InvalidPart`. The upload no longer exists,
so now it answers `404 NoSuchUpload`, as S3 does. A retry that joined a
completion in flight answered `500 InternalError` when that completion
failed; now it answers the same error as the first request (for example a
400).

### Fixed — A copy of an object onto itself must change something

A CopyObject onto its own key with `MetadataDirective: COPY` and no other
change rewrote the object (and encoded its delta again). S3 refuses such a
copy, so now the proxy answers `400 InvalidRequest` with the S3 message. A
self-copy with `REPLACE`, or with a new storage class or encryption
setting, still works.

### Fixed — A request to a missing bucket answers `NoSuchBucket`

A LIST of a missing bucket answered an empty 200, a DELETE answered 204, and
a GET or HEAD answered `NoSuchKey`. Clients that check whether a bucket
exists with a LIST (such as rclone and Terraform) took the bucket as
present. Now all of them answer `404 NoSuchBucket`, as S3 does. The proxy
asks for the bucket only after a miss, so a request that finds its object
costs nothing more. A LIST with `max-keys=0` now answers no keys (it
answered one).

### Fixed — PutObject conditionals follow S3

A PUT with `If-Match` on a missing key answered 412; now it answers
`404 NoSuchKey`, as S3 does. `If-Match` compared weakly, so `W/"etag"`
matched; now it compares strong ETags only. `If-None-Match` with an ETag
(not `*`) was compared like a GET condition; S3 supports only `*` on a PUT,
so now another value answers `501 NotImplemented`.

### Fixed — On the filesystem backend, a folder is not an object

On the filesystem backend, key `a` is a file and keys under `a/` live in a
directory `a`. A GET or HEAD of a key whose path is a directory answered 200
with the directory's size and then failed in the body; now it answers
`404 NoSuchKey`. A PUT that needs a file where a directory is, or the
reverse, answered `500 InternalError`, which SDKs retry; now it answers
`400 InvalidRequest` with a message that names the limitation. The
[S3 API compatibility](https://deltaglider.com/docs/reference/s3-api-compatibility) page
describes it.

### Fixed — A `metadata=true` listing names user metadata as HEAD does

The `metadata=true` ListObjectsV2 extension named a user metadata key `foo`
as `x-amz-meta-user-foo`, which is the storage form, while HEAD and GET name
it `x-amz-meta-foo`. Now the listing uses the same map as HEAD, so both name
it `x-amz-meta-foo`.

### Fixed — Conditional and range requests answer as S3 does

A date condition compared the object's time to the nanosecond with an HTTP
date, which has whole seconds only. So a client that sent back the exact
`Last-Modified` it received got 200 for `If-Modified-Since` (never 304), and
412 for `If-Unmodified-Since` and for a conditional copy. Now every date
condition compares whole seconds. A 304 now carries `ETag` and
`Last-Modified`, and no XML body headers. `If-Range` was ignored, so a resumed
download of a changed object got new bytes after old ones; now a validator
that does not match serves the whole object with 200. A suffix range on an
empty object is 416 (it was a 206 that promised one byte and sent none), and
a HEAD with `Range` answers 206 (it answered 200).

### Fixed — A ZIP download that cannot write its file cleans up

In Chrome and Edge, when the browser refused to write the picked file
after the server answered (a revoked permission, a locked file), the new
empty file stayed and the connection stayed open. Now the download closes
the connection and deletes the empty file.

### Fixed — Backends does not offer a key change that the server refuses

While a backend's legacy (decrypt-only) key slot held an older key, the
Backends page offered **Rotate key** and a mode change. The server refuses
both, because the current key has no free slot to move to. The operator
saw the refusal only after generating and storing a new key. Now both
controls are disabled, and the page says to clear the legacy key first. A
conflict with another tab or admin on these changes now says so, instead
of "Re-encryption proposal failed".

### Fixed — The setup wizard shows a failed connection test

When the setup wizard's **Test connection** request failed with a network
error or a server error, the spinner stopped and no message showed. Now
the wizard shows the error, and **Next** stays disabled.

### Fixed — Screen readers name the admin form fields

The admin forms showed each field's label as plain text that was not
linked to its input. A screen reader announced most inputs and switches
as "edit text" or "switch" with no name. Now every admin form control has
a name: its visible label where it has one, else a short description.

### Fixed — A cleared provider display name is saved

When an operator cleared an OIDC provider's display name and saved, the
GUI left the field out of the request. The server read an absent field as
"keep", so the old name stayed while the form showed it empty. Now the GUI
sends the empty name, and `PUT /_/api/admin/ext-auth/providers/:id` reads
`display_name: ""` as "clear".

### Fixed — An edit typed just after an apply is kept

After an apply, a config panel read its section again and replaced the
form with the result. An edit typed while that read was in flight was
lost, and the panel showed no unsaved changes. Now the read replaces the
form only when it has no new edits. Otherwise the edits stay, and the
panel shows them as unsaved. The read also no longer hides the form.

### Fixed — A write on the filesystem backend survives a power loss

The filesystem backend wrote each object to a temporary file, made that
file durable, and renamed it into place. The rename changes the directory,
and the proxy never made the directory durable, so after a power loss the
object could be missing although the write had succeeded. Now every write
also makes its directory durable, and a migrate's batched durability
covers the directories of its copies.

### Fixed — Too much metadata on an S3 backend answers 400, not 500

On an S3 backend, the proxy stores its own metadata fields next to the
client's user metadata, and S3 allows 2 KB for both together. A PUT whose
user metadata was within 2 KB but over the limit with the proxy's fields
got `500 InternalError`. Now it gets `400 MetadataTooLarge`.

### Fixed — A configuration change no longer leaves an old background task running

Each S3 backend starts a background task that removes stale listing index
objects every 6 hours. A configuration change, a migrate, or a re-encrypt
builds new backends, but the old task kept running with the old
credentials. Now the task stops with its backend.

### Fixed — A range GET past the end of an object answers 416

The size that a range GET is checked against can be stale, for example
after a smaller overwrite on another instance. On a backend with proxy
encryption, a range that started past the end of an older-format object
crashed the request, and on the filesystem backend the response declared
more bytes than it sent. Now such a range answers `416 InvalidRange`, and a
range end past the object is cut to the object's last byte.

### Fixed — A PUT on the filesystem backend no longer fails with 404 during a DELETE

A DELETE of the last object under a prefix removes the empty directories
above it. A PUT into a neighbouring prefix could create its directory just
before that removal, and then fail to create its file, so the client got
`404 NoSuchKey` for a PUT. Now a write creates its directory again when it
is gone, and tries again. The reference write also no longer re-creates a
bucket that a concurrent request deleted.

### Fixed — The YAML editor accepts every valid lifecycle action

The section schema that the admin YAML editor and `config schema` use
described the lifecycle `action` as the Rust variants (`Transition: {…}`),
not as the YAML that the proxy reads (`action: delete`, or a map with
`type: transition` or `type: retain-newest`). So the editor marked every
valid lifecycle action as an error. The schema now describes the YAML
form. Also, `force_path_style`, `allow_local` and `bucket_key_enabled`
accept the strings `"true"` and `"false"` (as the loader does) in the schema.

### Fixed — A resumed re-encrypt or backfill counts the whole bucket

A re-encrypt or metadata-backfill job that restarts during its `counting`
phase resumes from its saved cursor, but it started its count at 0 again.
So the total covered only the objects after the cursor, and the progress
bar reached 99 % long before the end. Now the resumed count starts from
the count that was saved with the cursor.

### Changed — operator 0.3.0

The `DeltaGliderProxy` CRD gains `spec.router.trustedProxyCidrs`, so the
operator is now 0.3.0 (`deploy/operator.yaml` pins that image). Apply the
new `deploy/crd.yaml` before you upgrade the operator. The operator and the
Helm chart (0.3.0) now default to the 2.0.0 image, so a spec without an
explicit `image` runs 2.0.0.

### Fixed — The bucket busy banner is shown only to users who may list the bucket

`GET /_/api/admin/jobs/bucket/:bucket` answered any browser session for
any bucket, so a user learned the maintenance state of buckets it cannot
list. Now it answers `403` unless the session's user may list the bucket
(an admin, an open-access session, or an IAM user who sees the bucket).

### Fixed — An `allow-anonymous` grant never covers more than one object

The grant for a `GET` of a key with `*` or `?` was a permission pattern,
which also matched other keys. The principal lives for one request, so no
other key was served, but the grant was wider than the object. Now such a
key gets no grant, and the anonymous request is refused with `403`.

### Fixed — Pending OAuth logins are bounded

Every `GET /_/api/admin/oauth/authorize/<provider>` stored a pending login
for 5 minutes, with no limit, so a client that sent them in a loop grew
the proxy's memory. Now at most 10000 logins are pending; when the store
is full the oldest one is dropped (that user's login fails and can start
again), and the proxy logs `event=oauth_pending_full`.

### Fixed — `X-Forwarded-Host` / `-Proto` count only from a trusted proxy

With `DGP_TRUST_PROXY_HEADERS=true`, any client's `X-Forwarded-Host`
counted for the same-origin (CSRF) check of admin requests and the OAuth
callback address, and any client's `X-Forwarded-Proto` set the `Secure`
flag of session cookies. Now these headers count only on a connection
from a `DGP_TRUSTED_PROXY_CIDRS` network, the rule that already covers
`X-Forwarded-For`.

### Fixed — A failed login never stores an unknown access key as typed

A failed `login-as` or browser connect with an access key that no user
has put the typed value into the audit log and the admin GUI's audit
view. That value can be a secret key pasted into the wrong field. Now the
entry names it `unknown-key:` and a short hash, so repeated attempts with
one value still group. A known access key id stays readable.

### Fixed — The bootstrap login no longer hands the browser a refused key pair

With declarative IAM users, the S3 API refuses the bootstrap pair, but the
bootstrap password login still stored that pair for the file browser, so
every browser request failed with `403`. Now the login stores the pair
only when the S3 API accepts it. The authentication reference said that
the bootstrap pair and IAM users are both tried; it now says which pair
works in which mode.

### Fixed — OAuth users without admin rights can use bulk copy, move, delete and ZIP

The bulk object endpoints (`/_/api/admin/objects/*`) accepted the browser
session of an IAM user who connected with access keys, but refused the
browser session of a user who signed in through OAuth/OIDC with
`admin_session_required`. Now that session acts under the user's own IAM
policy, like the same user's S3 requests.

### Changed — `DGP_TRUST_PROXY_HEADERS=true` needs `DGP_TRUSTED_PROXY_CIDRS`

With trust on and no CIDR list, the per-IP rate limiter and the IP
binding of admin sessions used the first `X-Forwarded-For` address, which
the client writes. Any client could lock out a chosen IP address, escape
the limiter, or use a stolen admin cookie from another address with a
forged header. Now the proxy refuses to start with
`DGP_TRUST_PROXY_HEADERS=true` and no valid `DGP_TRUSTED_PROXY_CIDRS`, and
one client-IP rule serves every decision. The Kubernetes operator sets
the CIDRs from the new `spec.router.trustedProxyCidrs` (default: every
private range).

**Upgrade:** if you set `DGP_TRUST_PROXY_HEADERS=true`, also set
`DGP_TRUSTED_PROXY_CIDRS` to the networks of your reverse proxies or load
balancers (for example `127.0.0.1/32` for a proxy on the same host), before
you upgrade. Operator users: set `spec.router.trustedProxyCidrs` to the pod
network of the cluster.

### Fixed — An uppercase `x-amz-content-sha256` no longer fails a `PUT`

The proxy compared the body hash in lowercase hex with the header as sent,
so a correct hash in uppercase hex failed with `BadDigest`. Hex is now
compared without regard to case.

### Fixed — Anonymous requests no longer lock out a shared client IP

The S3 brute-force limiter counted every refused request, also one with
no credentials, a malformed header or an unknown access key. Behind a load
balancer every client can share one IP address, so 100 anonymous `GET`s
locked the whole S3 API for 10 minutes, public-prefix reads included. Now
only a signature that the proxy checked and refused counts (on the form
upload too), and a locked-out IP still gets public-prefix reads.

### Changed — A migrate to a filesystem backend is about twice as fast

A migrate made every copy durable on its own before the next one (one
fsync per object), which cost most of the time for small objects. Now the
migrate makes its copies durable in one batch every 20 objects, before it
saves its cursor, so a crash never loses a copy that the saved cursor
counts. A resumed migrate copies its first page again. In a debug build,
1000 small objects from a filesystem backend to another one took 5.2 ms
each before and 2.9 ms each after. Every other write keeps its fsync.

### Changed — The bulk ZIP download streams, with no size limit

`GET /_/api/admin/objects/zip` read every selected object into memory,
built the whole archive, and only then sent it. Because of this, one ZIP
was limited to 500 MB, and the proxy held up to 1 GB for each download.
Now the proxy streams the archive while it reads each object through the
same streaming path as an S3 `GET`, so server memory stays small for any
object and any selection size. The 500 MB limit is removed. Entries are
stored without compression and use ZIP64 records where a value needs them
(an entry of 4 GiB or more). An object that fails after some of its bytes
are sent stops the response before the central directory, so the download
fails and never looks complete. In Chrome and Edge, a file that the browser
created for a download that then fails is deleted. A ZIP download now writes a
`bulk_zip` audit entry, like a bulk copy, move, or delete.

### Docs — The proxy-AES to SSE-KMS recipe uses the migrate job

The key-rotation guide said to run a re-encrypt job after a switch from
proxy-AES to SSE-KMS. The job refuses SSE backends, so the old objects
were never rewritten. Recipe C now moves the buckets to a new SSE-KMS
backend with the migrate job. It also says that on an in-place switch,
**Clear legacy key** stays disabled until no object uses the legacy key.

### Fixed — An edit of a named backend keeps its explicit `key_id`

A section `PUT` replaces the whole `backends` list, and the proxy kept an
absent `key` and `legacy_key` from the running config, but not an absent
`key_id`. So an edit of a named proxy-AES backend that did not repeat
`key_id` changed the backend's key id to a derived one. Objects written
before the edit carry the explicit id, which then matched no configured
key, so reads of them failed.
Now one rule covers `key`, `key_id` and `legacy_key`: absent keeps the
value, `null` clears it, and a value replaces it. An id is kept only with
its own key, so a new key without a `key_id` still gets a derived id.

### Added — Clear the legacy key from the shim banner, when nothing needs it

The decrypt-only shim banner told operators to clear `legacy_key` "once all
legacy-stamped objects are gone", but nothing showed whether they were gone.
A re-encrypt job that succeeded proves this for one bucket only, and only
if it ran after the rotation. Now
`GET /_/api/admin/backends/:name/legacy-key-usage` reads the metadata of
every object and delta reference on the backend and counts the ones under
the legacy key id. The count is exact up to a limit (10000 objects by
default); a scan that stops at the limit says so. The banner shows the
count, and its **Clear legacy key** button is enabled only when the scan
is complete and finds nothing. The confirm dialog says that an object under
the legacy key cannot be read after the clear.

### Added — The OIDC provider form sets the network policy

An identity provider on a private address or behind a private CA needs
`extra_config.allow_local` and `extra_config.ca_cert_path`, but the admin
UI had no fields for them, so only the API or YAML could set them. Now the
provider form has an **Allow http:// and private addresses** switch, with
the warning that the proxy then reaches internal addresses, and a
**CA certificate file** field. A save keeps the other `extra_config` keys.
When the proxy refuses the provider with `422` (for example, an issuer URL
on a private address without `allow_local`), the form shows the reason
inline instead of in a short-lived toast.

### Added — The rule tester shows what an anonymous caller may do

The trace response carries `anonymous_grant`, but the admin UI showed only
the decision. So `allow-anonymous` on a `PUT` looked like an allowed upload,
although the proxy refuses it with `403`. Now the **Request rule tester**
shows an **Anonymous access** box for every `allow-anonymous` decision. It
names the one object that the caller may read, the bucket and prefix that
the caller may list, or the public prefixes of the bucket. For a write, it
says that nothing is granted.

### Fixed — A provider type other than `oidc` is refused when you save it

The admin API and a declarative apply accepted any `provider_type`, for
example `google`. The proxy then skipped the provider, so its sign-in
button never worked, and nothing said why. Now create and update answer
`422`, and a declarative apply fails with no change to the database. The
message names `oidc` as the only type. A provider of another type that a
declarative config already holds still boots, with a warning in the log.

### Fixed — Declarative IAM audit entries name the admin client

The audit entries that a declarative IAM apply writes
(`iam_reconcile_user_create` and the others) had an empty user agent, and
their IP fell back to the socket address, because the reconcile did not
get the admin request's headers. Now they carry the request's user agent
and forwarded IP, like every other admin change.

### Fixed — Replicas and archived objects keep their creation time

A replication copy and a lifecycle transition copy got the time of the
copy as their `LastModified`. So a replica looked newer than its source
(`newer-wins` compares these times, and a rule in the opposite direction
copied it back), and a lifecycle rule on the destination counted ages
from the copy. Now both copies keep the source object's creation time,
as a bucket migration and a re-encryption already do. The admin bulk
copy still makes a new object with a new time, as S3 `CopyObject` does.

### Fixed — A migrate cancel that a restart interrupts still cleans up

When the proxy stopped (a rolling deploy, a crash) while a migrate job was
`cancelling`, the next boot marked the job `cancelled` but did not run the
cancel. The copies that the job wrote to the destination and its staging
route stayed. Now the next boot runs the cancel: it deletes the staged
copies and removes the route, as a cancel without a restart does.

### Fixed — `s3 purge` and the bucket-ACL verbs refuse a proxy endpoint

The engine verbs (`ls`, `cp`, `rm`, …) stop with exit code `2` when
`--endpoint-url` is a DeltaGlider Proxy, but `s3 purge`,
`s3 get-bucket-acl`, and `s3 put-bucket-acl` sent their requests to the
proxy anyway. Now they send the same `GET /_/health` probe first and stop
with the same message and exit code.

### Changed — The admin API shows backend access key ids

The config export, the storage section, and the backend list hid the
`access_key_id` of each S3 backend, so the operator could not see which
key a backend uses. An access key id is not a secret, so these responses
now show it; the Backends page shows it too. The secret stays hidden. An
applied document with the same key id and no secret keeps the current
secret, as it already does for the bootstrap pair.

### Fixed — A sanitised 500 logs its cause, once

A request that failed with `500 InternalError` sends the client a generic
message, and the proxy meant to log the real cause at ERROR. It logged it
under the target `dgp::sanitised_error`, which the default log filter
(`deltaglider_proxy=…`) drops. So a GET that could not decrypt because the
object's key id does not match the backend's key left only "Internal
server error" in the log. Now the cause, for example "object was encrypted
with key id 'A', but this backend is configured with key id 'B'", is
logged at ERROR under the crate's own target. Keys are never logged.

The cause is logged once: a second ERROR line that repeated only the
client text "Internal server error. See server logs for details." is gone.

### Fixed — A key too long for the backend is a 400, not a 500

A key with a part longer than the filesystem's 255-byte name limit (for
example a 250-character `.zip` name, which gains `.delta`) failed with
`500 InternalError`, and SDKs retried it four times. Now it gets
`400 KeyTooLongError`; an S3 backend's own `KeyTooLongError` is passed on
the same way. `s3-api-compatibility.md` lists the limit per backend.

### Fixed — A lockout says that it is a lockout, and for how long

A locked-out sign-in got a bare `429` (or `{"ok": false}`), so the UI showed
"Login failed: Login failed", even for the correct password. Now every
admin sign-in surface answers `429` with `Retry-After` and
`{"error": "too_many_attempts", "message": "… Try again in N min.",
"retry_after_secs": N}`; the S3 API keeps `503 SlowDown` and adds
`Retry-After` and the wait to the message.

After too many failed sign-ins the proxy refuses every attempt from that
address for a while, including one with the right password. The sign-in
forms showed "Login failed: Login failed", so the operator kept retrying.
Every sign-in form (admin password, IAM keys, re-login, browser session) now
shows "Too many sign-in attempts. Try again in N min." and reads the wait
from `Retry-After` (or `retry_after_secs` in the JSON body) when the server
sends it. A wrong password shows "Login failed: wrong password." once.

A locked-out browser that started or finished a single sign-on flow got
`200` and a page that said only "Please wait and try again". Now the
authorize and callback pages answer `429` with `Retry-After` and the
themed error page names the wait, for example "Try again in 10 min.".

### Changed — The bootstrap access key id is visible, and its removal is explicit

The Credentials page showed an empty access key id field, because every GET
and export redacted it, and it said "to remove them, clear both fields".
Clearing both fields with no IAM users turned S3 authentication off at
runtime. Now the access key id (an identifier, not a secret) is shown; the
secret stays redacted, and an unchanged key id with no secret keeps the
secret on apply. `DELETE /_/api/admin/config/bootstrap-credentials` removes
the pair; it and every other config change refuse to remove it while no IAM
users exist. With IAM users, the pair becomes the fallback for an empty IAM
DB instead of an ignored edit.

In the UI, the field shows the configured access key ID, and a **Remove
bootstrap credentials** button removes the pair after a confirmation.

### Added — OIDC providers in private networks

An identity provider on a private address or behind a private CA (an
in-house Keycloak or Dex) could not be used: discovery refused the address,
and the proxy trusted only public roots. Now a provider's `extra_config`
takes `allow_local: true` (http:// and private addresses allowed, cloud
metadata never, as for backends and webhooks) and `ca_cert_path` (a PEM
bundle added to the trust roots). The admin API and the declarative
reconciler check the issuer URL against that policy at save time (422 with
the reason), and the admin API checks the CA file. Create and update
responses no longer echo `client_secret`. Discovery and token errors keep
their cause (for example `UnknownIssuer`). `set-up-sso.md` no longer
suggests `curl` as a check of what the proxy can reach.

### Fixed — IAM users count as credentials at boot

A declarative config whose only credentials were `access.iam_users`, and a
GUI-mode proxy whose config DB held IAM users but whose config had no
bootstrap SigV4 pair, both refused to start with "No authentication
configured". Now the startup check runs after the config DB is open and
counts declarative `iam_users` and existing IAM DB users as configured
credentials. The fatal help text names these options.

### Security — S3 clients cannot reach the coordination bucket

The `config_sync_bucket` holds the synced IAM database, the replication
leases and the reference locks, but any client with write access to it
through the proxy could replace them (for example, put back an old IAM
copy that re-enables a disabled key on every instance). Now the proxy
refuses every S3 request to that bucket with `403`, for every identity,
hides it from ListBuckets and the admin bucket list, and refuses it in the
admin bulk endpoints. A config that makes it public, aliases onto it, or
uses it in a replication or lifecycle rule is refused. As a second line of
defence, the sync refuses a downloaded copy with rows older than the last
synced copy.

### Fixed — Session cookies are `Secure` when TLS comes from the YAML file

The `Secure` flag on admin session cookies followed only the
`DGP_TLS_ENABLED` variable, so a listener with `advanced.tls.enabled: true`
in the YAML file sent cookies without it. Now the flag follows the TLS state
of the running listener. The docs no longer claim that `DGP_SECURE_COOKIES`
defaults to `true`: unset means automatic.

### Fixed — TLS no longer panics on the first HTTPS request

With `tls.enabled: true` the proxy panicked on the first HTTPS handshake
(self-signed) or at startup (user PEM): the dependencies enable two rustls
crypto providers, and rustls refuses to pick one. Now the proxy installs
aws-lc-rs as the process default before anything builds a TLS config. An
integration test boots the listener in both modes and sends HTTPS requests.

### Changed — The admission chain holds at most 1000 blocks

The proxy checks the admission blocks for every request, and the chain had
no size limit (a 20000-block config was accepted). Now a config with more
than 1000 operator blocks is refused with an error that names the count and
the limit, on load and on every admin apply.

### Changed — A refused reserved key says which rule refused it

A `PUT` of a key such as `docs/reference.bin` or `backups/db.sql.delta` got
"reserved for internal use" with no reason. Now the message names the key,
the rule and the reason (the proxy stores the delta baseline and the
delta-encoded objects under these names), and links the new "Reserved and
normalised keys" section of the S3 API compatibility reference. That section
also lists the keys that the proxy changes or refuses and that S3 stores
unchanged: a leading `/` is removed, and empty (`//`) or `..` segments are
refused.

### Changed — The `s3` CLI verbs refuse a DeltaGlider Proxy endpoint

The `s3` verbs run their own delta engine and write the storage layout
themselves, so they must talk to the storage backend. Pointed at the proxy,
they failed with an unclear `400` on the internal key names. Now each engine
verb (`ls`, `cp`, `rm`, `sync`, `stats`, `verify`, `migrate`) first sends one
unauthenticated `GET /_/health` to `--endpoint-url`. When the endpoint is a
DeltaGlider Proxy, the verb stops with exit code `2` and says to use the
backend's endpoint, or a plain S3 client for the proxy.

### Fixed — An `allow-anonymous` request rule lets the matched read through

An operator-authored `allow-anonymous` rule (for example, the documented
`allow-public-zips` rule) marked the request as anonymous, but the
`$anonymous` principal got its permissions only from the bucket's
`public_prefixes`. On a bucket without public prefixes, authorization then
refused the request with `403`, while the trace said `allow-anonymous`.
Now the rule grants exactly the request that matched, when it is a read: a
`GET` or `HEAD` of that object, or a listing of that bucket with that
prefix. Writes are never granted. One function decides the grant for the
live path and for the trace, which reports it as `anonymous_grant`.

### Fixed — A one-off job with failed objects no longer shows "succeeded"

A re-encrypt or backfill job records a failed object and goes on to the
next one. At the end the job settled as `completed` (shown as `succeeded`)
even when every object failed. Now such a job settles as
`completed_with_errors` when some objects went through, and as `failed`
when none did; `last_error` names the failure count. A migrate whose
source cleanup fails to delete some objects is also `completed_with_errors`.
On the Jobs screen the row shows "N failed", which opens the Failures tab.

### Fixed — A migrate cancel stops within 20 objects and removes its copies

A migrate job checked for a cancel only once per 1000-object page, so a
cancel waited for the page to end, and the cancelled job left its copies on
the destination. Now the job checks every 20 objects and saves its progress
at the same points. A cancel or a failure before the routing flip releases
the source bucket's write gate at once, then deletes the copies that this
job wrote to the destination (found by the job id in their `dg-migration`
metadata; other objects stay), then removes the staging route.

### Fixed — Moving a bucket back no longer brings deleted objects back

A migrate job copied the source on top of whatever the destination bucket
already held. After a move from A to B that kept the safety copy on A, an
object deleted on B came back when the bucket moved back to A. Now a migrate
refuses a destination that already holds objects: the job fails in its
`stage` phase, before any copy, and the error names the object count. The new
`"target": "mirror"` option (the "exact mirror" checkbox in the migrate
dialog) makes the destination an exact copy instead: destination objects that
the source does not hold are deleted before the flip, and each delete is
audited as `maintenance_migrate_mirror_delete`.

### Fixed — Small drift in the admin UI, the docs and the logs

- Docs search: a result no longer shows the changelog's "GENERATED FILE"
  comment, and a search for an identifier in backticks (for example
  `replication_target_only`) finds it and shows it in the snippet.
- An unknown page under `/_/` (for example a mistyped `/_/setings`) shows a
  404 page in the UI theme with a link home, not a bare "not found". Missing
  files (assets, source maps) still get the plain 404.
- An unknown settings page no longer marks Dashboard as the current page in
  the sidebar.
- The re-encrypt proposal no longer says that rewritten objects get a new
  Last-Modified. The job keeps each object's Last-Modified and ETag.
- The docs no longer call `/_/stats` unauthenticated. It answers only an
  admin session (`401` otherwise); the examples now sign in first.
- The Jobs screen can start the metadata-backfill job: **New job → Backfill
  metadata…**. The job and its API are documented in the jobs reference.
- A HEAD that finds no bucket or no object on an S3 backend (a routing or
  existence probe) logs at debug. It used to log a WARN "S3 error" line.
- Sortable table headers (object browser, event outbox) show a focus ring in
  both themes, and Space sorts as well as Enter.

### Fixed — The upload page keeps up with many small files

Every upload progress event rebuilt the whole queue and re-rendered every
row, so the cost of a batch grew with the square of its size: 300 small
files took about nine minutes. Progress now goes to a keyed store and
reaches the page at most once every 50 ms, the next file starts as soon as
the previous one ends (not after a render), and the queue list renders only
the rows in view. 1000 small files upload at the speed of the server, with a
bounded page memory.

### Fixed — An encryption change on the Backends page keeps the other backends intact

The Backends page built the `backends` list for its section PUT from the
backend summaries, which carry only a few fields. Because the PUT replaces the
whole list, an encryption change on one backend removed `allow_local` and the
`encryption` block from every other backend: an `http://` S3 backend was
refused, and a proxy-AES sibling was switched to `mode: none`. The page now
reads the storage section, copies every entry as it is, and changes only the
target's `encryption`. The PUT carries `If-Match`, so a concurrent edit is
refused instead of overwritten.

### Fixed — Rotate key no longer makes existing objects unreadable

The **Rotate key** button sent only the new key, because the admin UI never
sees the current one. The server then dropped the current key, so every
object written under it answered `500` and the re-encrypt job failed on every
object. Now a config apply that changes a proxy-AES key (or moves a backend
away from `aes256-gcm-proxy`) and does not set `legacy_key` keeps the previous
key as `legacy_key`, together with the key id that the old objects carry. A
mode change used to keep the key without its id, so the shim matched no
object; it now keeps the id too. The apply is refused when the one legacy slot
already holds a different key, or when the new key keeps the old `key_id`.
Send `legacy_key: null` to drop the previous key on purpose.

### Changed — Declared buckets are created at boot on S3 backends too

A bucket declared under `storage.buckets` was created at boot only on a
filesystem backend; on an S3 backend its first write failed with
`NoSuchBucket`. Now the proxy creates a missing declared bucket on either
kind of backend (on S3: `HeadBucket`, then `CreateBucket` only when it is
missing; a failure only warns). `DGP_BOOT_CREATE_DECLARED_BUCKETS=false`
turns this off.

### Fixed — The admin UI loads compressed, and the file browser skips the docs stack

The UI's HTML, JS and CSS went out uncompressed (several MB on a first
load), and the file-browser page preloaded the 330 kB markdown stack that
only the docs need. The UI routes (and `GET /_/api/docs`) now answer gzip or
br when the browser accepts it; S3 responses are not touched. The markdown
stack moved to the lazy docs chunks, and `check-bundle-fingerprints.sh`
fails the build if `index.html` loads it up front again.

### Fixed — Bucket migration and re-encryption keep each object's time

A migrated or re-encrypted object got the time of the copy as its
`dg-created-at` (served as `LastModified`). After a migration every object
looked new, lifecycle ages started again, and newer-wins compared the copy
times. Now both jobs stamp the destination with the source object's
created-at, on every copy path (buffered, delta, spooled, streamed).
`reference.bin` baselines keep the real time.

### Changed — Bulk copy, move, delete and ZIP work for users without admin rights

The bulk actions in the file browser needed an administrator session, so a
user who signed in with an access key could select files but not act on
them. Now the bulk endpoints (`/_/api/admin/objects/*`) also accept that
browser session, and the proxy checks every key against the user's own IAM
permissions with the S3 API's rules (`aws:SourceIp` included). A key that
the user may not use is reported per key with `AccessDenied`; the others are
processed. A folder listing returns only the keys that the user can see.

### Fixed — Two tabs editing one config section no longer overwrite each other

The config endpoints were last-writer-wins: a second browser tab applied its
stale copy of a section over the first tab's edit, with no warning. Now the
section GET, `GET /config` and the export return a version in `ETag`; the
section PUT, `PUT /config` and `POST /config/apply` accept `If-Match`, and a
stale one gets `409 Conflict` with the current version. The admin GUI sends
`If-Match` on every section apply, and on a conflict it keeps the edits and
offers to reload or to review them against the new version. A write without
`If-Match` is not checked.

### Fixed — Webhook delivery: local receivers, fast dead letters, a Failing state

A webhook URL on `http://` or on a private address applied with only a
warning, and then every event retried eight times and failed. Now:

- `event_delivery.allow_local: true` allows `http://` and private or
  loopback addresses for the webhook URLs (cloud metadata stays refused),
  like a backend's `allow_local`. The admin UI has an **Allow local
  receivers** switch.
- A config apply that adds a URL that the policy refuses is refused. A URL
  that the config already held only warns, so an upgrade still boots.
- An error that no retry can fix (a refused or invalid URL, an invalid
  header, no target) fails the row after one attempt. Its error starts with
  `[permanent]`.
- The event-outbox API returns `delivery_state` (`failing` when the newest
  delivery failed) and `last_delivery_error`; the admin UI shows **Failing**
  instead of **Active**.
- The redaction of URLs in error text no longer turns the advice "(use
  https://)" into "(use <invalid-url>)".

### Fixed — A hung backend no longer hangs requests, and the proxy notices it

The health probe re-checked only backends that were already unhealthy, so a
backend that hung after boot stayed "Connected", and requests to it waited
for minutes (a 60 s read timeout, three times). Now every backend is probed
every 30 s (`DGP_BACKEND_HEALTH_INTERVAL_SECS`). A backend request without a
large body has a 30 s deadline, retries included
(`DGP_BACKEND_REQUEST_TIMEOUT_SECS`); when it passes, or the connection
fails, the client gets `503 ServiceUnavailable` naming the backend (before:
`500 InternalError`), and the backend is marked unhealthy at once, so the
next requests get the gate's 503 without a wait. Uploads and server-side
copies keep their old timeouts. `GET /_/ready` now lists each backend's live
state in `backends`, and reports not-ready when every backend is down.

### Changed — A backup restore replaces users and groups (point-in-time)

A restore of `iam.json` added the users and groups that the instance did not
have, and it kept everything else. A user that someone created or changed
after the backup survived the restore, so a restore was not a return to the
backup's state. Now a restore replaces the users, groups, OIDC providers,
mapping rules and external identities with the backup's, in one database
transaction: a failure part-way leaves the database as it was. Add
`iam=merge` to `POST /_/api/admin/backup` (or pick "Merge" in the restore
dialog) to get the old behaviour. The result reports `users_deleted` and
`groups_deleted`.

### Fixed — Admin UI and object browser, from a browser review

- **A new or duplicated user's secret is shown.** Create and Duplicate
  select the new user, and the URL change cleared the one-time secret
  before anyone saw it. The credentials now stay in a dialog, with copy
  buttons, until the admin presses "I have copied it".
- **Lifecycle Run now asks first.** It shows the preview (the keys, their
  count and bytes) and runs only on the button that names the count.
  Preview is a tab in the job drawer, not a toast.
- **Upload.** The page opens at the current folder, even a read-only one:
  it says "You cannot upload to …" and offers the writable prefixes
  instead of moving the destination by itself. For admin sessions it
  refuses a file over `max_object_size` or the remaining quota before the
  upload starts. The Buckets page edits `max_object_size`.
- **Download** streams through the browser from a short-lived presigned
  URL, in one click, instead of holding the whole object in page memory.
- **Numbers.** The analytics hero shows the saved share (never more than
  100% smaller), and the cache "avg per entry" divides the used bytes.
  A passthrough file says it is stored as-is, not that compression is off.
- **Sessions.** A session that expires mid-edit asks to sign in again in a
  dialog, keeps the edits and retries the step. A non-admin in Settings
  reads that the account has no admin rights. The "files only" tip is
  remembered per user and is one line on a phone.
- **Navigation.** An unknown admin link shows a not-found page with the
  nearest real page. A `?object=` link into another bucket sends its first
  request to that bucket. Double-click on a file opens the preview.
  The palette's Show YAML and Apply YAML open the YAML dialog.
- **First run.** The empty browser links to the setup wizard, the wizard
  keeps its apply warnings on screen, and the fatal no-authentication
  message shows YAML. The startup banner names every backend.
- **Accessibility.** Text and primary buttons reach 4.5:1 contrast in both
  themes; one `<main>` and one `<h1>` per view; no button inside a button;
  named progress bars and row buttons; clickable pills are buttons; every
  confirmation is a dialog instead of `window.confirm`; focus returns to
  where it was when an overlay closes.
- **Polish.** Bucket-name inputs explain an invalid name instead of
  rewriting it; the theme follows `prefers-color-scheme` until you pick
  one; the Apply dialog disables Apply when there is nothing to apply;
  the Credentials page no longer says the admin password encrypts the IAM
  database. An admin UI apply still rewrites the config file in canonical
  form; the configuration reference now says so.

### Fixed — Leases and locks read a racing conditional write as a lost race

With config sync on, the replication lease, the reference lock and the backend
CAS probe make conditional writes to S3. AWS answers two conditional writes
that race each other with `409 ConditionalRequestConflict`. These paths
checked only for `412 PreconditionFailed`, so a 409 made a lease or lock step
fail with an error instead of reporting that another instance won. One shared
rule now reads both answers as a lost race, everywhere.

### Added — Garbage collection of listing-facts entries whose object is gone

The removal of listing-facts entries after a delete is best effort: its
queue is in memory, so a crash loses it, and an entry that the server stored
in the same second as the delete is kept on purpose. Such entries never give
a wrong answer, but they stayed in the bucket forever. Every six hours, each
instance now reads a part of each bucket's facts namespace (20 pages, and it
goes on from there the next time), checks the objects that the entries
describe, and deletes the entries whose object is gone or was overwritten.
An entry younger than one hour is never deleted. Set
`DGP_LISTING_FACTS_GC=false` to turn this off.

### Fixed — A filtered LIST reads at most one page budget per request

For a user whose policy covers several prefixes, the proxy lists each prefix
that the policy can see and skips the keys that the user cannot see. The limit
of 10,000 backend pages applied to each prefix, not to the request. So a
policy with many prefixes that hold many hidden keys could make one LIST read
many times that limit. The limit now applies to the whole request, including
the checks that decide which folders to show.

### Fixed — A webhook endpoint keeps its delivery state when its URL token is rotated

The proxy records the delivery result of each webhook endpoint, and a retry
posts only to the endpoints that failed. It knew an endpoint by the hash of
its full URL. When an operator rotated a token in the path or query of an
endpoint URL while an event waited for a retry, the endpoint looked new, and
the retry posted the event to it a second time. Now the proxy knows an
endpoint by its position in the list and by its scheme, host and port. The
same URL listed twice is now one endpoint. Delivery rows written by earlier
releases still count.

### Fixed — The listing-facts cleanup no longer removes a peer's new entry, and misses no deleted object

On an S3 backend, deleting a delta or encrypted object queues the removal of
its listing-facts entries. When another instance wrote the same key again
before the queue ran, the removal deleted the new entry too, so a LIST
reported the stored size of the new object until a HEAD restored the entry.
Now the removal deletes the entries that the S3 server stored before the
delete (by the `Date` of the delete response). An entry stored in the same
second or later is deleted only when it does not describe the object that is
in the bucket now. The delete of a plain
object also removes its entries now: an object from a multipart upload that
the proxy assembled has one, and it stayed forever. When `DeleteBucket`
removes the facts of an otherwise empty bucket, it now uses one batch
request per 1000 entries instead of one request per entry.

### Fixed — The replay cache costs nothing when it is off, and less under load

With `DGP_REPLAY_WINDOW_SECS=0` the replay check is off, but the proxy still
stored the signature of every mutating request, up to 500,000 entries. When
the cache is full, the proxy removes the oldest entries before the next
request. It removed them only down to the cap, so under a steady load every
following request repeated that removal. Now the check stores nothing when it
is off, the removal goes down to 90 % of the cap, and the periodic cleanup
keeps entries only for the replay window.

### Fixed — Fewer false `503 SlowDown` answers from the fenced reference write

With config sync on, the write of a delta prefix's `reference.bin` is
conditional on the version that the writer saw. Two cases gave the wrong
answer. First, when the response of that write was lost (a timeout), the
proxy sent the write again. The second write found the first one and was
refused, so the proxy answered `503 SlowDown` and removed the baseline that
it had just written. Now the proxy reads the object after a refused write:
when it holds exactly the bytes of this request, the write succeeds. The
same check covers the rewrite of only the metadata of `reference.bin`: when
the object carries exactly the metadata of this request, the rewrite succeeds.
Second, AWS answers two conditional writes that race with
`409 ConditionalRequestConflict`. The proxy read that answer as an ordinary
error that clients do not retry. Now it is a lost race, and the client gets
`503 SlowDown` and retries.

### Security — A `Deny` exception now hides keys from a LIST

A user with an `Allow` on the whole bucket and a `Deny` on part of it (for
example `Allow` `read`, `list` on `releases/*` and `Deny` on
`releases/internal/*`) could list the denied keys. The proxy classed the
listing as unrestricted, because it looked only at the `Allow` rules, so it
did not filter the keys. A listing is now unrestricted only when no `Deny`
rule can match a key under the requested prefix, and the per-key filter hides
every key that a `Deny` on `list` matches. The same classification also
ignored the actions of the `Allow` rules: a `write`-only grant on a large
prefix made the proxy scan that prefix for visible keys, and the listing
could fail before it reached the readable prefix. Only rules that grant
`read` or `list` count now.

### Changed — One multipart upload can hold at most half of the spool budget (`DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES`)

A multipart upload larger than 64 MiB keeps its parts in the spool directory
until it completes. A part used to reserve only the budget that its upload did
not hold yet. So when one upload held the whole budget, each further part
reserved nothing and the proxy wrote it anyway. The disk use of that upload had
no limit, and every other request that needed spool space failed until the
upload completed or expired. Now one upload can hold at most
`DGP_SPOOL_RELAY_UPLOAD_MAX_BYTES` of spool space. The default is half of
`DGP_SPOOL_MAX_BYTES` (8 GiB with the default of 16 GiB), and `0` removes the
per-upload limit. A part that would take the upload past the limit fails with
`413 EntityTooLarge`, and the message names the variable and the limit. The
limit applies to every client multipart upload larger than 64 MiB. A part that
finds no free budget fails with `503 SlowDown`, as before.

### Fixed — Listings skip the internal listing-facts namespace

On an S3 backend the proxy keeps one small object per delta or encrypted
object under `.dg/facts/` at the root of the bucket. A dot sorts before
digits and letters, so a listing without a delimiter from the root (for
example `aws s3 sync`, rclone, or a replication walk) read every facts object
before the first user key: one backend request per 1000 facts. A listing of
the prefix `.dg/` with a delimiter also showed `.dg/facts/` as a folder. Now a
listing jumps past the facts namespace when a backend page ends inside it,
and a listing never shows a folder inside it.

### Fixed — A large request that waits for spool space no longer blocks small requests

The spool budget was a semaphore that gives free space to the request at the
head of its wait queue. While one large delta GET waited for space, every
request that must not wait (a small delta PUT, a relayed multipart part, an
encrypted upload) found no free space and failed with `503 SlowDown`, even
when most of the budget was free. Now a request that must not wait gets any
space that is free. A waiting request takes only the space that other
requests release while it waits, so it still gets its space when enough
requests finish.

### Fixed — A delta written against a replaced baseline is no longer acknowledged

With config sync on, the fence of the cross-instance reference lock covered
only the writes of `reference.bin`. A PUT that encodes a delta against an
existing baseline does not write `reference.bin`, so the fence did not check
it. When the lock of that PUT lapsed and another instance replaced the
baseline in the meantime, the delta still landed and the PUT answered 200.
The object could not be read afterwards, because its delta did not match the
new baseline. After it writes a delta, the proxy now reads the fence of
`reference.bin` again. If the baseline changed, the proxy deletes the delta
and fails the request with `503 SlowDown`, which S3 clients retry. Every
delta write goes through this check, including replication and the legacy
reference migration.

### Fixed — an SDK retry of a PUT or DELETE inside its signing second is served

When a PUT succeeded but a load balancer lost its response, the SDK retried
within the same second. SigV4 timestamps have 1-second granularity, so the
retry carried the same signature, and the replay cache rejected it with
`400 Request replay detected`: the object was stored, but the client saw a
failed upload. A duplicate PUT or DELETE that arrives less than one second
after the first copy, on the proxy's clock, is now served. A later duplicate
is still rejected, and POST requests stay strict.

### Fixed — an SSRF-refused backend endpoint is a 400

Adding an S3 backend whose endpoint the SSRF guard refuses (an `http://` or
loopback URL without `allow_local`) returned `500 Failed to rebuild engine`.
It now returns 400 with the same message, and nothing changes.

### Fixed — multipart relay parts and delta codec files count against the spool budget

Two more kinds of scratch file lived in the system temp dir, outside
`DGP_SPOOL_MAX_BYTES`. The first kind is the relay parts of large multipart
uploads, which stay on disk until the upload completes or is aborted. The
second kind is the reference copy that the delta codec writes for each
small-object encode and decode. Both now live in the spool directory
(`DGP_SPOOL_DIR`) and count against the budget. The relay directory moves from
`<system temp>/deltaglider-mpu-relay` to `<spool dir>/deltaglider-mpu-relay`.
Uploads that are in progress during an upgrade are lost, as on any restart,
and startup still sweeps the old directory. The rule is the same as for
encrypted uploads. An `UploadPart`, a multipart completion and a small delta
PUT already hold spool space or a lock, so they do not wait for more: when the
budget is in use they fail with `503 SlowDown`, and S3 clients retry. A small
delta GET holds nothing, so it waits for space up to
`DGP_SPOOL_ACQUIRE_TIMEOUT_SECS`. Keep `DGP_SPOOL_MAX_BYTES` above the relay
parts of the multipart uploads that you expect to be open at the same time.

### Fixed — encrypted uploads keep their temporary files inside the spool budget

With proxy-AES encryption, a large upload or a multipart upload encrypts its
body into a temporary file before it goes to the backend. That file was in the
system temp directory and did not count against `DGP_SPOOL_MAX_BYTES`, so many
large encrypted uploads at the same time could fill the disk. For a multipart
upload the proxy also joined the parts into a second temporary file outside the
budget. Both files now live in the spool directory (`DGP_SPOOL_DIR`) and count
against the budget. The proxy reserves the space before it locks the
deltaspace, and an upload that already holds spool space never waits for more.
When the budget is in use, the upload fails with `503 SlowDown`, which S3
clients retry. Size `DGP_SPOOL_MAX_BYTES` for about twice the total size of the encrypted
uploads that run at the same time.

### Added — Tokio schedule-latency histogram (opt-in build flag)

A binary built with `RUSTFLAGS="--cfg tokio_unstable"` now exports
`deltaglider_tokio_schedule_latency_range_total{range}`: the number of task
wake-ups per wake-to-poll latency range. It shows ready tasks that wait for a
worker, which the poll-time series cannot show. Tokio is now at 1.53, which
added this histogram. A default build does not change. The metrics reference
explains how to read the series and what a bad value looks like (#87).

### Fixed — Lock and lease expiry no longer depends on the node clocks

The cross-instance reference lock and the replication leader lease stored an
expiry time on the writer's clock, and other instances compared it with their
own clocks. An instance whose clock ran ahead could take a lock that was
still held, and one whose clock ran behind waited on a dead lock. Expiry is
now judged by the S3 server's clock: the lock object's `Last-Modified`
against the `Date` of the response that reads it. The lock body keeps its
old fields and gains `ttl_secs`, so an instance on the previous release still
reads it; a body written by such an instance is judged as before.

### Fixed — A writer that lost the reference lock can no longer overwrite a peer's baseline

With config sync on, a PUT holds a cross-instance lock while it writes a delta
prefix's `reference.bin`. A writer whose lock lapsed (a long pause, or a clock
far ahead) could still write after a peer took the lock, and overwrite the
peer's new baseline, which orphans the peer's deltas. The write is now
conditional on the reference that the writer saw when it took the lock
(`If-Match`, or `If-None-Match: *` for a new baseline). When another writer
changed it in between, the PUT fails with `503 SlowDown`, which SDKs retry,
instead of overwriting it. Backends without conditional writes (Backblaze B2)
keep the old unconditional write; they are refused for multi-instance delta
storage anyway.

### Changed — A replayed mutating request is refused for its whole valid life

The replay window was 2 seconds, so a captured PUT or DELETE replayed after
2 seconds, but inside the 900-second clock-skew tolerance, was accepted. The
window now defaults to the clock-skew tolerance (`DGP_CLOCK_SKEW_SECONDS`).
GET and HEAD signatures no longer enter the replay cache, because a replayed
read has no effect and SDKs repeat read signatures within one second. A
request that fails still gives its slot back, so SDK retries work.
`DGP_REPLAY_WINDOW_SECS` still sets another window, and `0` switches the
check off.

### Changed — lifecycle run-now starts the run in the background

`POST /_/api/admin/jobs/lifecycle:<name>/run-now` waited until the rule
finished, so a rule over a large bucket held the admin request open for the
whole sweep. The endpoint now takes the
rule lease, opens the run-history row, starts the run in the background, and
answers `202` with `run_id` and `status: "running"`. Poll
`GET /_/api/admin/jobs/lifecycle:<name>/runs` for the result. The Jobs screen
does this for you: the Runs tab refreshes while a run is in progress. A client
that read the counters from the run-now response must read them from the run
history instead.

### Added — per-endpoint delivery state in the event log

Each row of `GET /_/api/admin/event-outbox` now carries `deliveries`: for
each webhook URL or Slack channel, whether it accepted the event, the number
of attempts, and the last error. URLs are redacted. On the Event log page,
the status cell shows how many endpoints accepted the event, and you can
expand a row to see each endpoint.

### Fixed — a Slack retry posts only to the channels and URLs that failed

With several Slack Incoming Webhook URLs, a retry posted the message again to
the URLs that had already accepted it. In bot-token mode, a message that
reached at least one channel counted as delivered, so a channel that failed
never got it. Slack delivery now uses the same per-target state as raw
webhooks (`event_deliveries`, one row per URL or channel): each failed URL or
channel retries on its own, and no channel gets the message twice.

### Fixed — a raw webhook retry posts only to the endpoints that failed

With several `webhook_urls`, the dispatcher posted to the endpoints in order
and stopped at the first failure. The endpoints after it did not get the event
until the failing one recovered, and every retry posted the event again to the
endpoints that had already accepted it. Now the proxy records the result of
each endpoint in a new `event_deliveries` table (schema v27). A failing
endpoint does not stop the others, and a retry posts only to the endpoints
that have not yet succeeded. Upgrade: rows that are pending at upgrade time
have no per-endpoint history, so their next attempt posts to every endpoint
once more.

### Changed — IAM config sync merges changes from every instance

Before, a config-sync download replaced the whole IAM table set with the copy
in the bucket. When two instances changed IAM at about the same time, one
instance lost its change, for example a user that it had just created. Now
each instance keeps the database that it last shared with the bucket
(`deltaglider_config.db.sync-base`) and uses it as the base of a three-way
merge. Rows are matched by name. A change that one side made is kept, and a
delete on one side is a delete on both sides. When both sides change the same
row, the more recent change wins, a delete wins over an edit, and the proxy
writes an `iam_sync_conflict` audit entry. External identities, group members,
and mapping rules follow their user or group by name when an id changes.
Mapping rules have no name, so schema v28 gives each rule a `rule_uid`. When
two instances edit the same rule, the merge keeps one rule (the more recent
edit) instead of both versions. The upgrade derives the uid of an existing
rule from its content, so equal rules on two instances get the same uid.

When both sides change the same row, the merge compares it column by column
with the base (the permissions count as one column), so a key rotation on one
instance and a permission edit on the other both survive; only a column that
both sides changed goes to the more recent change. A rename of a user, group,
or provider is matched by the row's id and creation time, and it is applied
to the other side before the merge, so a login or a membership change on the
other instance still reaches the renamed row. Two users that two instances
created with one name and different access keys (for example two people with
one IdP display name) stay two users: the one whose access key sorts later is
renamed to `<name>-<tag>`, where the tag is the first 8 hex characters of
the SHA-256 hash of its access key id, on every instance alike. OAuth provisioning of a taken name uses the same suffix
instead of `-2`. When the merge would give one access key to two users (for
example two rotations to one imported key), it no longer deletes one of them:
the more recent user keeps the key, and the other one is disabled with a
stand-in key (`DISABLED-DUPLICATE-...`) and keeps its name, secret,
permissions and memberships, so that an admin can give it a new key. An
`iam_sync_conflict` audit entry names both users. A failed commit of the
merge rolls back.

Upgrade: the schema moves to v26 and v28, which add a `sync_mtime` column to
the IAM tables and a `rule_uid` column to the mapping rules. The first sync
after the upgrade has no merge base, so the merge keeps every row of both
sides: a create or edit that was not synced yet survives, and a delete that
was not synced yet comes back. An instance reads the schema version of a
synced database before it migrates it: it refuses a newer one, and it merges
an older one after it migrates a copy. The rows of an older copy have no
change time, so a conflict with them goes to the copy in the bucket.

### Changed — The IAM database has its own encryption key (upgrade step for multi-instance)

The encrypted config database (`deltaglider_config.db`) used the bootstrap
password hash as its SQLCipher key. So anyone who could read the config file
could decrypt the IAM database, and `--set-bootstrap-password` made the
database unreadable. The database now has its own key: `DGP_CONFIG_DB_KEY`,
or, when that variable is unset, a random key in the file
`deltaglider_config.db.key` next to the database (mode 0600), which the proxy
generates on the first start. The bootstrap password only signs admin
sessions and gates the admin GUI. `--set-bootstrap-password` and
`PUT /_/api/admin/password` no longer touch the database.

The first start after the upgrade opens the database with the bootstrap
password hash and re-encrypts it with the new key. The re-encryption works on
a copy, and the copy replaces the original only after it opens with the new
key, so a failure leaves the original unchanged. Back up the key together
with the database from now on: a database without its key cannot be read.

Upgrade steps:

- **One instance:** nothing to do. Back up `deltaglider_config.db.key` with
  the database.
- **Several instances with `config_sync_bucket`:** generate one key
  (`openssl rand -hex 32`) and set it as `DGP_CONFIG_DB_KEY` on every
  instance before you start this release. An instance with a sync bucket and
  without the variable refuses to start, and the admin API refuses to set or
  change `config_sync_bucket` on an instance without the variable. Upgrade all instances together and
  make no IAM changes during the rollout: instances on the old release cannot
  read uploads under the new key. For the rollout, also set
  `DGP_CONFIG_DB_ACCEPT_LEGACY_SYNC=true` on every instance, so that the new
  release accepts a synced database that an old instance wrote under the hash,
  and remove it when the rollout is complete. Without it, a synced database
  that opens only with the hash is refused: the hash is in configuration files
  and backups, so anyone who can write to the bucket and knows the hash could
  plant an IAM database. An instance whose key
  differs refuses the synced database with an error that names
  `DGP_CONFIG_DB_KEY`, and never overwrites the synced copy.
- **Kubernetes operator:** with `bootstrapPassword.autoGenerate`, the operator
  adds a `dbKey` to the `<name>-bootstrap` Secret and injects it as
  `DGP_CONFIG_DB_KEY`. Without it, add `DGP_CONFIG_DB_KEY` to the env Secret;
  the operator does not scale beyond one pod without it.
- **Helm:** set `auth.configDbKey` (or `DGP_CONFIG_DB_KEY` in
  `auth.existingSecret`) before you raise `replicaCount` with config sync.

To rotate the key later, set `DGP_CONFIG_DB_KEY_PREVIOUS` to the old key and
`DGP_CONFIG_DB_KEY` to the new one, and restart. A database, a sync merge
base, or a synced copy that opens only with the previous key is re-encrypted
with the new key. The synced copy follows: an instance uploads its database
once when the database changed key at start, after a recovery promotion or
`--set-bootstrap-password` re-encrypted it, and when it merged a synced copy
that opened only with the previous key.

A full backup restore no longer refuses a backup whose bootstrap password
hash differs from the running instance's: the hash no longer protects the
database, so the restore adopts the backup's admin password. When
`DGP_BOOTSTRAP_PASSWORD_HASH` is set, the running password stays, because
that variable sets it at every start.

The recovery wizard of a locked database now accepts a config DB key, or,
for a database from an older release, the bootstrap password hash.

### Changed — `DELETE photos/` deletes only the folder marker, as on S3

A `DeleteObject` request for a key that ends in `/` deleted every key under
that prefix. On S3, the same request deletes only the object named `photos/`,
which S3 clients create as the marker of an empty folder. A client that
cleaned up a folder marker lost the whole folder. The proxy now deletes only
the marker, and a missing marker is a success with nothing deleted. To delete
a folder, list its keys and delete them with `DeleteObjects`: the object
browser, `aws s3 rm --recursive`, and `deltaglider_proxy s3 rm -r` all do
this. The environment variable `DGP_RECURSIVE_DELETE_PAGE_SIZE` is gone.

A `PutObject` request for a key that ends in `/` failed with
`InvalidArgument`. It now stores a zero-byte folder marker, and a listing shows
the marker as a zero-byte object. A request with a body for such a key still
gets `400 InvalidArgument`. On the filesystem backend, the marker is a file
named `.dg-folder-marker` inside the folder, so a key whose last part is
`.dg-folder-marker` is refused there. `deltaglider_proxy s3 rm -r` now also
deletes the folder markers under the prefix and the marker of the folder
itself, unless `--include` or `--exclude` narrows the delete.

### Fixed — A prefix-scoped user could not list keys that sort after many hidden keys

A user whose policy allows only some prefixes of a bucket, such as
`releases/team-a/*` and `releases/team-z/*`, got a listing that the proxy
filtered key by key. To fill a page, the proxy read the whole bucket in key
order and skipped the hidden keys, up to a limit of 10,000 backend pages. When
more hidden keys than that sorted between two visible ones, every request for
the next page failed with `InvalidRequest`, so the later visible keys could not
be listed. The proxy now reads only the prefixes that the user's `Allow` rules
can reach and merges those listings in key order. Hidden keys outside those
prefixes cost nothing, and every visible key can be listed. A policy that
cannot be narrowed to prefixes, such as an `Allow` on the whole bucket with
`Deny` exceptions, still uses the limited scan.

### Changed — CLI: recursive prefixes are directories, and `rm` globs are relative

`deltaglider_proxy s3 rm -r s3://releases/v2` deleted the keys under `v2/`
and also the keys under every sibling that starts with the same letters, such
as `v2-rc/`. The CLI listed the raw prefix `v2`, and S3 returns every key that
starts with it. `cp -r`, `sync`, and `migrate` had the same fault; `migrate`
also wrote destination keys with `//` in them. These verbs now treat a
non-empty prefix as a directory: `v2` and `v2/` both select only `v2/...`.

`rm -r --include` and `--exclude` globs now match the key relative to the
prefix, the same as in `cp -r`, `sync`, and `migrate`. A glob that names the
full key, such as `releases/tmp/*`, must drop the prefix and become `tmp/*`.
A glob without a `/`, such as `*.zip`, works as before.

### Fixed — CLI downloads could write outside the destination directory

A key such as `pre//etc/cron.d/evil` made `cp -r` and `sync` write to
`/etc/cron.d/evil`, because the key below the prefix was an absolute path.
Keys with `..` segments escaped the same way. The CLI now skips, with a
warning, every key that could resolve outside the destination directory.

### Fixed — CLI: session tokens, copied metadata, and `verify` on foreign objects

- The `s3` verbs now send `AWS_SESSION_TOKEN` (or the profile's
  `aws_session_token`) with every request, so temporary (STS) credentials
  work. Before, the CLI read the token and did not send it.
- `cp`, `sync`, and `migrate` between two S3 locations now keep the source
  object's user metadata. A `--metadata` flag on `cp` replaces one key.
- `s3 verify` on an object that another tool wrote reported `MISMATCH`
  (exit `9`), because the object has no DeltaGlider checksum. It now reports
  `UNVERIFIABLE` and exits `0`.

### Fixed — Listings reported the stored delta size instead of the object size

A `ListObjects` request on an S3-backed bucket reported each delta object with
the size and ETag of its stored delta, not of the object itself. A LIST
returns only what the backend stores, and the original size and ETag live in
the object's metadata, which a LIST does not return. A 3 MB `firmware.tar` was
listed as `46 B`, the object browser showed that size, and a sync tool that
compares sizes copied the object again on every run. Objects on a
proxy-encrypted S3 backend had the same fault: they listed with the size and
ETag of the encrypted data.

Every upload that stores an object in another form (a delta, or encrypted
data) now also writes an empty index object under `.dg/facts/` in the same
bucket. Its key holds the stored object's key, ETag, and size, and the
original size and ETag. A listing page reads these index objects with one more
listing request and reports the original size and ETag, on every proxy
instance and after a restart. An index object applies only to the stored
object with exactly that key, ETag, and size, so a stale one is ignored. An
overwrite removes the index objects that the backend stored before the new
one, so when two proxy instances overwrite the same key at the same time, the
index object of the later write stays. A delete removes the object's index
objects in the background: the proxy collects the deletes for a moment, reads
the index range of each folder once, and removes the entries with batched
`DeleteObjects` requests. A delete of 1000 objects then costs a few requests,
not 1000. Listings never show `.dg/facts/`, and an upload to a key under
`.dg/facts/` gets `400 InvalidArgument`. A tool that lists the backend bucket
directly (not through the proxy) sees these zero-byte objects; a delete of an
empty bucket through the proxy removes them first.

An object stored before this release lists with its stored size until the
proxy reads its metadata once, with a download or a `HEAD` request, on a
proxy that listed it before. The proxy then writes the index object in the
background. A `metadata=true` listing now sends a `HEAD` request for each
encrypted object whose index object is missing, so it reports the original
size too.

The proxy also remembers the original size and ETag of each stored object that
it writes, reads, or lists, so a page whose objects are all in this cache sends
no extra request. The cache holds about 120,000 objects by default (for
60-byte keys); `DGP_LIST_SIZE_CACHE_MB` (default `32`) sets its size.
`LastModified` in a listing is always the time that the backend reports, so it
does not change between two listings of the same object. The new counter
`deltaglider_backend_head_requests_total` counts every object metadata (HEAD)
request that the proxy sends to S3: to the storage backends and to the
config-sync bucket. The new counter `deltaglider_listing_facts_requests_total`
counts the requests for the index objects.

### Fixed — Folder sizes in the object browser showed the stored size

The folder-size scan added up the stored sizes, so a folder of deltas showed a
few hundred bytes. The scan result (`GET /_/api/admin/usage`) now reports:

- `total_size` and each child's `size`: the original size of the objects, the
  same as the size of a file.
- `stored_size`, on the total and on each child: the bytes stored on the
  backend, including the delta baselines. The quota fallback uses this value.
- `sizes_estimated`, on the total and on each child: `true` when the original
  size of some objects is not known to this proxy (see the entry above). Those
  objects count their stored size instead, which is smaller for a delta and
  slightly larger for an encrypted object, so the total is approximate. The
  object browser then shows the size as `≈ 12 MB`. For a scan that stopped at
  its object limit (`truncated`), it shows `≥ 12 MB`.
- `age_seconds`: the age of the result. `stale_seconds` is now `0` while the
  result is fresh instead of a negative number.

The scan makes one listing of the folder and no other requests. It reads the
baseline sizes from that listing, so it no longer lists the whole bucket and
reads each baseline separately.

### Fixed — Filesystem listings missed keys when the prefix ended inside a name

A listing without a delimiter on a filesystem backend returned no keys when the
prefix ended inside a name (for example `nightly/pg`), while the S3 backend
returned the matching keys. Both backends now return the same keys.

### Fixed — A ZIP download hid the files it could not read

The bulk ZIP download of the object browser skipped each file it could not
read without saying so, and when it could read none of them it returned an
empty archive. A partial archive now contains `_deltaglider-skipped-files.txt`,
which lists each missing file and the reason. If a selected file already has
that name, the list gets a free name such as `_deltaglider-skipped-files-2.txt`.
When no selected file can be read, the request fails: with `404` when every
file is missing, with `403` when the backend denied access to any file, with
`413` when a file is too large, with `503` when the proxy or the backend is
overloaded, and with `502` for other backend failures.

### Changed — A new filesystem backend needs an absolute path

`POST /_/api/admin/backends` rejects a filesystem backend without a path or
with a relative path. A relative path resolves against the working directory
of the proxy process, which is different under systemd, Docker and a shell, so
the data could land in an unexpected place. The admin UI already required an
absolute path.

### Fixed — Copy events reported the stored delta size

`ReplicationObjectCopied` and `LifecycleTransitioned` events reported the
number of bytes that the copy transferred in `payload.content_length`. When
the copy sends the stored delta, that is the delta size, for example `43` for a
1 MB object. The field now holds the size of the object.

### Fixed — Successful admin logins were not audited

Only failed logins wrote an audit entry. Every successful login now writes one:
`login` for the bootstrap password, `login_as` for an IAM administrator, and
the existing `external_login`, `browser_session_connect` and
`open_browser_connect` entries for the other login paths.

### Fixed — The event outbox grew forever while delivery and replication were off

Every object write adds a row to the event outbox. While event delivery was off
and replication was disabled, nothing ever deleted those rows, so the encrypted
config database grew by one row per write. The dispatcher now deletes every row
that no reader needs. While replication is enabled, a row is deleted only after
replication has read it. A row that delivery already tried (a pending retry or
a failed delivery) is kept while delivery is off, so that an operator who turns
delivery off to repair an endpoint can still requeue those events afterwards.

### Changed — The apply dialog separates new warnings from existing ones

The "Review & apply" dialog showed every warning of the resulting
configuration, so a standing warning (for example the rate-limit warning about
`DGP_TRUST_PROXY_HEADERS`) appeared on every unrelated change. The section
validate and apply responses now return the warnings that the change introduces
in `warnings` and the warnings that the current configuration already produces
in `existing_warnings`. The dialog shows the new warnings prominently and folds
the existing ones away.

### Security — Authentication and authorization fixes

This release closes several authentication and authorization defects. Upgrade
promptly.

- A request is now honoured only when the S3 signature layer verified the same
  access key that the proxy resolved the caller to. Before this fix, a request
  that carried two `Authorization` headers, or a SigV2 query string next to a
  SigV4 header, could act as any user whose access key ID the caller knew.
- Authorization, admission blocks and the maintenance write gate now check the
  bucket, key and query exactly as the S3 layer decodes them. Before this fix,
  one percent-encoded character (for example `%2F`, `%74`, or `%70refix=`), or
  an extra `/` in front of the key, made the policy check a different resource
  from the one that the proxy served.
- An OAuth or OIDC login now receives an admin session only when the user is an
  admin, through direct or group permissions. Other users receive the
  browser-only session, which is the same session that an IAM non-admin
  receives from browser-connect.
- Every admin request now checks that the session's user is still an enabled
  admin. A user who is disabled or demoted loses the admin API on the next
  request.
- User names that start with `$` are reserved for built-in principals. The
  admin API, backup import and OAuth provisioning now refuse or strip them.
- On the filesystem backend, a key or a list prefix with a `.`, `..` or empty
  segment (for example `a/./secret.txt`, `a//secret.txt` or `prefix=a/./`) is
  now refused with HTTP 400. The filesystem resolves such a key to the file of
  `a/secret.txt`, while the policy check saw the literal key, so a Deny on
  `a/secret*` did not apply to reads, writes or listings. The check is in the
  filesystem backend itself, so replication and lifecycle writes into a
  filesystem bucket follow it too. The S3 backend stores keys literally and is
  not affected. On S3, a new key with an empty segment just before the file
  name (`a//x`) is now refused on upload, as other `//` keys already were.
- The admin log stream and the bucket scan stream now end within about one
  second when their session stops being an admin session. Before this fix, a
  disabled or demoted admin, or a revoked session, kept receiving every server
  log line until it disconnected.
- User names are now unique. Before this fix, an OAuth or OIDC user could pick
  an identity-provider name equal to another user's name and so share that
  user's `${iam:username}` prefix. OAuth provisioning now adds a suffix to a
  name that is in use (`dana-2`), and the admin API answers HTTP 409 to a
  create, clone or rename that would duplicate a name (a group rename too). The
  database upgrade renames all but one user of each existing same-name group
  and logs a warning: a local user keeps the name before an OAuth user, and
  otherwise the older user keeps it. A backup import renames a colliding user
  in the same way instead of skipping it. In declarative mode, a YAML user
  that has the name of an OAuth-created user but its own access key fails the
  apply. A user name
  of `.` or `..` no longer expands in `${iam:username}`.
  **Downgrade note:** the upgrade adds the unique index `idx_users_name`, and an
  older version keeps it. Drop the index before you downgrade, or an older
  version fails OAuth logins whose name is in use.

### Fixed — Replication run-now and the event consumer use the shared lease

With a coordination bucket configured, the replication scheduler took its
per-rule lease in the bucket, but the event consumer and the admin run-now took
a lease in the node-local database. So they did not exclude each other: a
reconcile run could delete, as an orphan, a copy that the consumer made during
the run. All three now take the same lease, and deleting a rule takes it too
for the duration of the purge. A single instance keeps the node-local lease, as
before.

- With the S3 lease, a worker could take a live lease from another worker of
  the same process, because a node could always reclaim its own lease. Now a
  node reclaims only a lease that an earlier process wrote (after a restart).
- The event consumer re-checks at every key whether the rule is paused or
  deleted. A key that the destination can never accept (for example a `.`
  segment on a filesystem destination) is recorded as a failure and no longer
  holds the event cursor for every rule.
- While another node runs a reconcile of a rule, the event consumer holds that
  rule's events, and the cursor with them, until the run ends. This keeps the
  consumer from copying objects that the run is about to delete.

### Changed — `${iam:username}` matches names that contain punctuation

Because authorization now compares policies against the decoded key, the
`${iam:username}` and `${iam:access_key_id}` templates insert the name as it
is. A policy on `home/${iam:username}/*` now matches the key
`home/dana@corp.com/report.pdf` for the user `dana@corp.com`. A name or access
key that contains a character that changes the meaning of a pattern (`/`, `*`,
`?`, `$`, `{`, `}` or `%`) cannot be inserted safely. If one of a user's
effective permissions uses the template, that user now gets no permissions at
all, and the proxy logs a warning. Rename such users to keep their access.

### Changed — A paused replication rule also pauses event-driven replication

Before this release, pausing a rule stopped only the scheduled reconcile run.
The event consumer still copied new objects and propagated deletes. Now a
paused rule does nothing, and the events for it during the pause are not
queued. Resuming the rule makes it due at once, so the next scheduler tick
starts a full reconcile run (from the start, not from a saved position) that
brings the destination in sync. With
`replicate_deletes: true`, that run applies the source's deletes too; to keep
deleted objects on the destination, turn `replicate_deletes` off.

### Changed — The persisted config file is no longer world-readable

The config file holds credentials and encryption keys. When the proxy writes
it, a new file now gets mode `0600`, and a rewrite keeps the owner and group
permissions of the old file but removes all permissions for other users. An
existing `0644` file therefore becomes `0640` on its next write.

### Changed — The build version is no longer advertised to anonymous callers

`GET /_/api/whoami` returns `version` only when the request carries a live
session. The login page still receives the auth mode and the list of external
login providers, which it needs before any login, but an unauthenticated caller
can no longer read the exact running version. The `version` label of
`deltaglider_build_info` on the unauthenticated `/_/metrics` endpoint is now
empty by default, which Prometheus treats as an absent label, so existing
dashboards keep their series shape. Operators whose fleet dashboards key on the
version can restore the label with `DGP_METRICS_EXPOSE_VERSION=true`. The admin
dashboard reads the version from the authenticated identity instead of the
scrape.

### Changed — Nothing served to anonymous callers identifies the build

A deployment could still be fingerprinted from surfaces that need no login.
Every one of them is now closed:

- The JS bundle embedded a build version and a build timestamp as Vite
  constants. Both are gone. The sidebar and the dashboard read the running
  version and build time from `GET /_/api/whoami`, which reports them only to a
  live session.
- The product docs, including the changelog that names every release, were
  inlined into the bundle as static assets. They are now embedded in the
  binary and served by `GET /_/api/docs` to a live session only; the docs
  viewer fetches them at runtime. The canned IAM policy catalogue
  (`/_/api/admin/policies`) moved behind the session for the same reason.
- Every object the proxy stores carries `dg-tool = deltaglider_proxy/<version>`
  as provenance, and a HEAD, GET, or `metadata=true` LIST returned it as
  `x-amz-meta-dg-tool` to anonymous readers of a public prefix. Those
  anonymous requests no longer receive that key; authenticated principals,
  and open-access mode (`authentication: none`, where nothing is private
  and the proxy's own tooling reads the `dg-*` keys), still do.
- `DGP_METRICS_BEARER_TOKEN` (new, optional) makes `/_/metrics` require
  `Authorization: Bearer <token>` — the Prometheus `authorization:` scrape
  setting — or an admin session. Unset keeps the endpoint public.
- A build guard, `scripts/check-bundle-fingerprints.sh`, runs in the Docker
  image build and in CI after the UI build. It fails the build if the
  bundle contains the crate version, a build timestamp, inlined docs, or a
  source map.

The static asset names still carry a content hash, third-party libraries
embed their own version strings, and a presigned URL for an object returns the
writer's `dg-tool` metadata to whoever holds the link (a signed request, not an
anonymous one). Those identify a build only to someone who
already holds a copy of every release; nothing in the bundle states the
version outright.

### Changed — No build of the proxy ships frontend source maps

A source map in the embedded bundle handed the full UI source to anyone who
could reach `/_/`. Source maps are now opt-in for the UI build
(`DGP_UI_SOURCEMAP=1`), so the Docker image, the release tarballs and the
demo image all embed none without any per-channel flag. A local debugging
build sets the variable.

### Fixed — Unknown paths under `/_/` returned the app shell with status 200

The catch-all route for the embedded UI served `index.html` for every path it
did not recognise, including mistyped admin API paths such as
`/_/api/admin/does-not-exist` and missing assets. API clients received a 200
HTML page instead of an error, and scanners saw every probe succeed. Only the
genuine client-side routes (`browse`, `upload`, `metrics`, `docs`, `admin`) now
fall back to the app shell. Unmatched paths under `/_/api/` return a JSON 404
for every HTTP method, and everything else returns a plain 404; both carry
`Cache-Control: no-store` so a cache in front of a mixed-version fleet never
keeps a 404 for an asset a newer instance serves.

### Changed — MinIO images for tests and the demo come from `pgsty/silo`

The `minio/minio` and `minio/mc` images disappeared from Docker Hub in
September 2026. The integration tests, the nightly run, the two Docker
Compose files, and the Docker Hub README example now start `pgsty/silo`, a
maintained fork of the MinIO server that keeps the `MINIO_*` variables, the
`server /data` command, the S3 and admin APIs, and the storage format, and
bundles the client as `mcli`. Nothing changes for the proxy itself or for
deployments that run their own MinIO.

## v1.19.0 — 2026-08-10

### Added — Cross-instance protection for the delta reference baseline

Each deltaspace keeps one `reference.bin` baseline, and every delta in that
prefix is decoded against it. Until now the read-modify-write that creates
this baseline was guarded only by a lock held inside a single process, so two
proxy instances that wrote into the same prefix at the same time could each
observe that no reference existed and each write a baseline. The second write
replaced the first, and every delta that pointed at the replaced bytes became
unreadable. Multi-instance deployments therefore depended entirely on the
operator routing every request for a prefix to the same instance.

When a coordination bucket is configured (`config_sync_bucket`), the proxy now
also takes a cross-instance lock around that read-modify-write. The lock is a
short-lived object in the coordination bucket, created with a conditional write
so that exactly one instance can hold it, and released as soon as the baseline
is written. A holder that dies without releasing the lock stops blocking other
instances once the lock expires. If another instance holds the lock for longer
than the acquire timeout, the upload fails with a clear error instead of
risking a second baseline.

Single-instance deployments are unaffected and pay no additional requests: with
no coordination bucket the in-process lock remains the only lock. Two settings
tune the behaviour: `DGP_REFERENCE_LOCK_TTL_SECS` (default 120) and
`DGP_REFERENCE_LOCK_ACQUIRE_TIMEOUT_SECS` (default 30).

### Fixed — Anonymous listings could reveal keys under private sibling prefixes

A public prefix such as `releases/` grants anonymous read and list access to the
objects below it. The per-key filter that enforces this compared the requested
prefix, rather than each returned key, against the grant. An unauthenticated
request for `?prefix=releases` without a delimiter therefore returned every key
that begins with that text, which includes a private sibling prefix such as
`releases-internal/`. Object contents stayed protected, but the key names and
their metadata were disclosed. The filter now evaluates each key, so a sibling
prefix that merely shares the name is excluded.

### Fixed — Server-side copies of large objects could exhaust proxy memory

`UploadPartCopy` read the whole source object into memory before it applied the
requested byte range, and it did not check the source size first. Because
pass-through objects may be stored up to 64 GiB, a routine multipart copy issued
by the AWS CLI or by boto3 could exhaust the memory of the proxy process. The
handler now rejects an oversized source with `EntityTooLarge`, which matches the
check that `CopyObject` already performed.

### Fixed — Webhook events could be discarded before they were delivered

The event outbox pruned rows below the position reached by the replication
consumer on every delivery pass, without regard to delivery status. When a
webhook target was unavailable and its events were waiting for a retry, those
events were removed before they were delivered, which broke the at-least-once
guarantee. The prune no longer runs while delivery is active; the existing
prunes for delivered and failed rows continue to bound the size of the outbox.

### Fixed — Replicated copies of encrypted objects could be unreadable

Replication and lifecycle copies carried the encryption markers of the source
object into the destination. When the destination does not encrypt on write,
those markers described an encryption that the stored bytes no longer had, and
reads of the replica failed. The copy paths now remove the markers, which is
what the client-facing copy handler already did.

### Fixed — A transient backend error could route a multipart upload elsewhere

While resolving which backend holds a bucket, a failed existence request was
treated as proof that the bucket was absent, and the request continued to the
next backend. A short outage on the backend that actually holds the bucket could
therefore send an upload to a different backend with the same bucket name. The
resolver now distinguishes a failed request from a negative answer and stays on
the backend that returned the error.

### Changed — Object writes and prefix deletions are substantially faster

Two problems on the write path are corrected. The counter database that records
per-bucket usage was opened with the default SQLite settings, so every object
upload and every deletion waited for its own flush to disk. It now uses
write-ahead logging, which removes that wait. Separately, deleting an object
listed the entire deltaspace to decide whether the reference baseline could be
reclaimed; during a recursive deletion this repeated for every object, so the
work grew with the square of the object count. The reclamation now runs once,
after the sweep. Deleting a prefix of 1100 objects previously exceeded the
request timeout and returned an error; it now finishes in about 45 seconds.

### Changed — The supply-chain gate is enforced again

`cargo deny` was configured for a version of the tool that no longer accepts
those settings, so the check failed to start, and the nightly workflow ignored
its result. The configuration is updated, the result is no longer ignored, and
the `rand` dependency is updated to clear an advisory. Known advisories that
have no available fix are listed explicitly, so any new advisory fails the
workflow.

### Fixed — Documentation that did not match the software

The Docker quick-start commands omitted the credentials that the proxy requires,
so the container stopped immediately on startup; the credentials are now
included and explained. The example configuration showed a TLS section without
`enabled: true`, so following it produced plain HTTP while appearing to
configure HTTPS; the required setting is now shown.

## v1.18.0 — 2026-08-08

### Added — Signed release provenance and a published security policy

Every release now carries Sigstore-backed build provenance: the binary
tarballs, the SHA-256 checksum file, and the SBOM are attested by the
release pipeline, and any downloaded artifact can be verified with
`gh attestation verify <file> --repo beshu-tech/deltaglider_proxy`.
A new `SECURITY.md` documents private vulnerability reporting (GitHub
advisories or email), concrete response targets — acknowledgement
within 2 business days, a fix or documented mitigation for critical
issues targeted within 14 days — and direct notification for
Commercial-plan customers when a security release ships. Together with
the SBOM that releases already carried, this makes the "signed builds,
SBOM, CVE response commitment" line on the pricing page a shipped fact
rather than a promise.

### Changed — License: GPL-3.0 → Business Source License 1.1

DeltaGlider Proxy is now licensed under the Business Source License 1.1
(BUSL-1.1). What this means in practice:

- **Production use stays free for most deployments.** The license grants
  free production use as long as the total compressed data stored through
  the proxy stays under 15 TB per organization, and the proxy itself is
  not resold as a hosted or managed service. Development, testing, and
  evaluation are free at any size.
- **Every release becomes open source on a schedule.** Two years after
  each version is first released, that version automatically converts to
  the Apache License 2.0.
- **Nothing is gated.** There are no license keys, no feature flags, and
  no phone-home. The full product ships to everyone; the license is a
  legal term, not a technical lock. The admin dashboard already shows
  your compressed footprint, so you can see for yourself which side of
  the 15 TB line you are on.
- **Old releases are unaffected.** Every release up to and including
  v1.17.0 was published under GPL-3.0 and remains under GPL-3.0 forever.

Deployments above the 15 TB grant, embedding in proprietary products,
and hosted-service resale require a commercial license — see
[deltaglider.com/pricing](https://deltaglider.com/pricing/). The pricing
model changed with the license: the TB-bracketed support tiers are gone,
replaced by a single flat Commercial plan that bundles the license,
signed builds, support, and everything else.

### Changed — operator 0.2.4 and Helm chart defaults track v1.17.0

The operator's pinned default proxy image and the Helm chart's
`appVersion` now point at v1.17.0, so a spec without an explicit `image`
deploys the release with the multipart-completion resilience fixes. The
Kubernetes guide's note about in-cluster DNS backends now names the
versions precisely: v1.17.0 and later accept `*.svc.cluster.local`
endpoints when `DGP_BACKEND_ALLOW_LOCAL` is set; older releases need the
Service's ClusterIP.

## v1.17.0 — 2026-08-04

### Fixed — CompleteMultipartUpload survives client disconnects and tolerates retries

Found by killing a load-balancer mid-request on a live cluster: when the
client's connection dropped while `CompleteMultipartUpload` was being
processed, the cancelled request future abandoned the half-done store,
the upload state rolled back, and the SDK's automatic retry was refused
with `InvalidRequest: Upload is already being completed` — the upload was
destroyed and the retry poisoned. This could be triggered by any dying
proxy hop or flaky network, on single-instance deployments too. The store
pipeline now runs on a detached task that a disconnect cannot cancel, and
a completion registry makes retries safe: an identical retried Complete
joins the in-flight completion (or returns the finished result from a
success tombstone), a retry with a different part list is refused, and a
failed completion clears the way for a fresh attempt. Covered by
deterministic disconnect/race tests (`DGP_TEST_COMPLETE_STALL_MS` hook).

### Fixed — one proxy's boot can no longer destroy another proxy's in-flight multipart parts

Large multipart parts are relayed to a directory under the system
temporary folder, and that directory was shared by every proxy process on
the host. The startup sweep that cleans crash leftovers deleted
everything it did not recognise — including the LIVE relay parts of
another proxy running on the same machine, whose upload then failed with
"Failed to persist relay part". Relay roots are now per-process; leftover
roots of dead processes are still reaped, but only after they have been
stale for an hour (tunable via `DGP_RELAY_FOREIGN_MIN_AGE_SECS`). Two
identical racing Completes also now both return the same success instead
of one being rejected (a consequence of the completion registry above),
and the concurrency test asserts the new converging contract.

### Changed — HA documentation states the full failure model

The scale-out guide now lists all four events that move the hash ring
(scale up, scale down, pod restart, readiness ejection) with their blast
radius, the all-or-nothing nature of per-pod readiness, and the admin
GUI's effective single-pod behaviour. The multi-instance guide gains the
per-instance state that was previously only in internal notes: metadata
cache staleness (and why directory-hash routing mostly neutralises it)
and rate-limit multiplication. Operator 0.2.3's status message now points
at backend connectivity when routers are up but no proxy pod is ready.

### Fixed — dev-mode backend guard now accepts in-cluster Kubernetes DNS names

The SSRF guard rejected every hostname ending in `.local` or `.internal`,
even with `allow_local: true` / `DGP_BACKEND_ALLOW_LOCAL=true` — and
Kubernetes in-cluster service names all end in `.svc.cluster.local`, so an
in-cluster MinIO or Ceph backend was unreachable by name (the error even
suggested the flag that then changed nothing). Dev mode now permits the
forbidden name suffixes while still refusing the named cloud-metadata
hosts; production mode is unchanged and still rejects them all. Found by
running the operator against a real cluster.

### Fixed — Kubernetes operator: 0.2.2

Three defects found by actually deploying the operator (none of them
reachable by unit tests): the published images were built on a newer
Debian than their runtime and died at exec with a glibc version error
(builder now pinned to bookworm to match the distroless runtime); the
status readers used the `/status` subresource, which needs an RBAC grant
the ClusterRole never had, so every deployment reported `0/N Progressing`
forever (now reads the whole object, which the existing grant covers);
and every documented `configYaml` sample kept the backend credentials
only in the env Secret, which a YAML-defined backend never reads — the
samples now use `${env:...}` references, which the proxy expands inside
the pod so credentials reach the backend without ever sitting in the
ConfigMap.

### Added — official Kubernetes operator with multipart-safe multi-pod routing

New `operator/` crate: a Kubernetes operator (CRD `DeltaGliderProxy`,
group `deltaglider.beshu.tech/v1alpha1`) that manages the proxy StatefulSet
(one PVC per pod), the config, the Services — and an HAProxy router that
**consistent-hashes S3 traffic by the directory of the URL path** (the
deltaspace). That routing is what makes a multi-pod deployment work with S3
multipart uploads: multipart state is per-pod, so behind a round-robin
Service the SDK's parallel `UploadPart` requests hit the wrong pods and
fail with `NoSuchUpload`. Directory-pinning routes every request that
touches one delta prefix — all keys in it, every multipart part — to the
same pod, which both keeps multipart uploads working and satisfies the
delta engine's single-writer-per-deltaspace reference lock (per-key
hashing would not: two keys in one prefix share one reference file).
Routing behaviour verified against haproxy:3.0.

Operator 0.2.0 lowers the friction of getting to a correct multi-pod
deployment. The multi-replica requirements are now **enforced**: when
`replicas > 1` but the spec has no config sync bucket, uses a filesystem
backend, or has no shared bootstrap password hash, the operator refuses to
scale up — a fresh deployment comes up with one pod, an already-running
fleet keeps its current size (healthy pods are never killed over a
preflight problem, and a transient Secret-read failure changes nothing) —
and the resource reports phase `Degraded` with the exact problems in
`status.message`. A broken spec can no longer scale into data corruption.
`spec.bootstrapPassword.autoGenerate: true` removes the manual hash step
entirely: the operator generates a random password once, stores it with
its bcrypt hash in a Secret named `<name>-bootstrap` (which deliberately
survives deletion of the resource, like the data volumes it decrypts),
and injects the hash into every pod. The operator image is published to
Docker Hub by CI on every operator version bump (skipped entirely when
the version is already published). Consistent hashing is the only multipart strategy
implemented — the trade-offs (ring remap on scale, per-pod upload loss on
restart) are documented in the operator README and in
`docs/product/how-to/scale-out-with-the-kubernetes-operator.md`. The Helm
chart remains the single-pod path and now says so explicitly.

The router stamps `X-Forwarded-For` (and the pods get
`DGP_TRUST_PROXY_HEADERS=true`) so rate limits, `aws:SourceIp` conditions,
and admin-session IP binding see real client IPs; ring membership tracks
`/_/ready` (real backend readiness), not just liveness. The Helm chart's
readiness probe now also points at `/_/ready` instead of `/_/health`,
matching the backend-health invariant shipped in v1.16.0.

## v1.16.1 — 2026-07-22

### Fixed — Verify no longer blames the scan cap for transient read failures

A partial Verify audit carried only one flag, so the UI always rendered the
"scan capped — raise `DGP_PARITY_MAX_OBJECTS`" advice even when the real cause
was a handful of objects whose reads kept failing transiently (backend
throttling) — raising the cap does nothing for that. The outcome now carries
the cause separately: a genuinely capped scan keeps the cap advice, while
unresolved reads render as "N objects couldn't be read — re-run the audit
(usually clears); if it persists, lower `DGP_PARITY_HEAD_CONCURRENCY`". The
server verdict sentence makes the same distinction.

## v1.16.0 — 2026-07-21

### Added — backend connection health is now enforced, end to end

A storage backend that can't be reached or whose credentials are rejected can
no longer hide (previously it booted silently and every request failed
one-by-one — a bucket on it even rendered as innocently "empty" in the
browser):

- **Boot probe.** Every configured backend (default + named) is probed at
  startup — an authenticated call, with a scoped-key fallback so
  bucket-restricted keys (e.g. Backblaze B2 application keys) don't
  false-alarm. Unhealthy backends are logged as ERRORs naming the cause
  (credentials rejected / endpoint unreachable / erroring). If **all**
  backends fail **definitively** (credentials rejected or unreachable — a
  merely-erroring/throttling backend never triggers this, so a provider
  hiccup can't cause a crash loop), the proxy **refuses to start**. Tunable
  via `DGP_BOOT_BACKEND_PROBE` = `enforce` (default) | `warn` | `off`.
- **Honest 503s.** Requests to a bucket routed to a backend with a
  *definitive* fault (credentials rejected / unreachable) answer a fast
  `503 ServiceUnavailable` naming the backend and cause — all verbs —
  instead of per-request timeout storms or misleading 404s. A reachable but
  erroring backend is flagged, never blocked. Unhealthy backends are
  re-probed every 30s, so recovery self-heals. The 503 (which names internal
  topology) is only sent to authenticated callers.
- **Apply gate.** Adding a backend or changing a backend's definition
  (endpoint, credentials) via the GUI or `config apply` now runs a live
  connection probe first — a typo'd secret or dead endpoint is **rejected
  with the exact cause** instead of going live silently. Unchanged backends
  are never re-probed.
- **GUI health.** Storage → Backends shows a live health badge per backend
  (Connected / Credentials rejected / Unreachable), a loud error card when
  one is down, and a **Test connection** button that runs the probe
  server-side — exercising the server's actual credentials (the old test
  ran from the browser and couldn't check credentials at all).
- **No more innocent empty states.** A failed listing in the file browser now
  renders as an error naming the cause ("bucket not found on its backend" /
  "bucket unavailable: backend X unreachable") instead of "No objects yet —
  add demo data". The bucket-usage chip stops showing stale counts for a
  bucket whose backend is unreachable.

### Fixed — misrouted buckets can no longer exist silently

A bucket routed to an **undefined backend name** was a warning ("route will be
ignored") and silently fell through to the default backend — where it 404'd.
It is now a **fatal config error**: the proxy refuses to boot with it, and
every apply / section save rejects it, naming the bucket, the missing backend,
and the available backends. Duplicate backend names are fatal for the same
reason. Additionally, a bare 404 on bucket probes (HEAD responses carry no
error body) was misread as a *transient* error, leaving an unrouted bucket
"transiently" unroutable forever and blocking backend discovery — now
correctly classified as "bucket absent".

### Fixed — GUI bucket edits no longer fail with a cryptic serde error

Editing a bucket's placement (or any storage setting) could fail with
`invalid storage section body: invalid type: null, expected a sequence` — a
raw serde error, unfixable from the GUI. Root cause: the server's JSON
merge-patch inserted `null` values verbatim for keys that didn't exist yet
(RFC 7396 defines null as *removal*, which is a no-op on an absent key).
Fixed per the RFC, and config errors now name the exact offending field
(`storage.buckets.<name>.public_prefixes: invalid type ...`) instead of a
path-less message.

### Changed — Verify scan-cap default raised to 1,000,000

The default `DGP_PARITY_MAX_OBJECTS` (max objects a Verify audit scans across
both sides before it caps and reports a partial result) is now **1,000,000**
(was 200,000). This is a runaway-scan safety ceiling — the audit already has a
throttle backstop and tunable concurrency — so the old default was capping
ordinary large mirrors (~100k objects/side) and reporting them as "not fully
verified" when they were fine. The new default covers ≈500k objects/side; still
overridable via the env var for even larger buckets.

## v1.15.5 — 2026-07-20

### Changed — Verify is now honest about what it proves (a metadata audit)

The replication **Verify** feature is now called an **Audit** and states plainly
what it does: a fast *metadata* audit that checks every source object exists on
the destination with matching **recorded** checksums and sizes — with **no
downloads**. It compares recorded metadata; it does not re-read the destination's
stored bytes, so it proves the two sides *agree*, not that the destination
reconstructs byte-for-byte. The old copy over-claimed a byte-level guarantee it
never delivered (the recorded checksum is copied source→dest verbatim on the
delta fast path, so a match there is a metadata match, not a proof of the landed
bytes). A clean audit now shows a **"Want byte-level certainty?"** panel that
names deep byte verification as a separate, upcoming capability — so the ceiling
of the audit is explicit, not implied.

We investigated a cheap "compare the backend ETag" shortcut to catch stored-byte
corruption without downloads and **rejected it**: it can't be gated safely across
encrypted, cross-backend, or multipart destinations without painting healthy
mirrors as corrupt. Real byte-level proof requires reconstructing and re-hashing,
which will ship as an explicit opt-in.

### Changed — one authoritative Verify verdict

The audit now returns a single server-decided verdict — **Verified in sync**,
**Not fully verified**, or **Differences found** — with a plain-language sentence,
instead of the screen inferring severity from raw counts. This removes cases where
the headline and the status icon could disagree (e.g. "685 differences" for a
backup where nothing was actually different).

### Fixed — Verify progress no longer looks frozen

On a large bucket the progress bar sat at an indeterminate "spinner" for the whole
listing phase (the slowest part), so a multi-minute audit looked stuck and got
killed. The bar now seeds an estimated total from the previous run's object count
(so it's determinate from the first update) and labels the phase ("Listing
objects…" → "Comparing…"); the exact total still corrects it once listing
finishes. The "scan capped" notice now says plainly that the rest is *unverified*
and names the `DGP_PARITY_MAX_OBJECTS` knob to raise the cap.

### Fixed — Verify no longer calls size-only matches "differences"

The **Verify** result counted objects that match on size but can't be
checksum-compared (no comparable checksum on both sides) toward its "N
differences found" headline, with an amber warning — so a backup where nothing
was actually wrong could read as "685 differences found". Those are matches, not
differences: the headline now counts only genuinely missing/extra/corrupt
objects, a size-only-only result reads **"No differences found"** with a neutral
info icon, and the explanation no longer asserts a single cause — it names both
(objects written to the backend directly instead of through the proxy, or the
two sides storing them differently) and states plainly that it is not a mismatch.

### Added — tunable Verify scan cap

`DGP_PARITY_MAX_OBJECTS` (default 200000) sets how many objects a Verify audit
scans across both sides before it caps and reports a partial ("scan capped")
result. Raise it for buckets larger than ~100k objects so the whole bucket is
covered in one audit.

## v1.15.4 — 2026-07-19

### Fixed — much faster replication Verify

The parity **Verify** audit on large S3↔S3 rules crawled (a ~99K-object backup
took ~30 minutes) because it checked objects in small batches, waiting for each
batch to finish before starting the next, and re-checked the tiny `.sha1`/
`.sha256`/`.sha512` checksum files even though it already knew their size. Verify
now streams the checks continuously and skips the checksum sidecars, so it
finishes several times faster. Concurrency is tunable via
`DGP_PARITY_HEAD_CONCURRENCY` (default 15) for cautious dialing on a slow backend;
the backend-throttle backstop is preserved.

### Fixed — Verify no longer shows a stale result mid-scan

While a new Verify was running, the screen could show the **previous** scan's
findings (with an old timestamp) as if they were current — which looked like the
running scan had already found problems. A running/cancelling Verify now shows
live progress instead of a phantom verdict.

### Fixed — Verify could report a stale size after an overwrite

On a filesystem destination, Verify's per-object cache keyed on the file's
logical checksum, which doesn't change when the same file is re-compressed
against a rotated baseline — so an overwritten object could be reported with its
**old** size. The cache now keys on the stored blob's own version, so an
overwrite is always detected.

### Changed — "Re-run won't help" is now "Re-run may help" for transient errors

A copy that failed on a **transient** error (a slow/stalled read, a timeout, a
throttle, a dropped connection) was shown as "Re-run won't help", discouraging a
retry that would in fact succeed. Those now read **"Re-run may help"**; only a
structural failure (permissions, missing bucket) stays a hard no.

### Changed — delete replication is a faithful mirror on every path

Delete replication now removes any destination object absent at source
regardless of provenance on **both** the scheduled reconcile and the
event-driven path (previously the event-driven path still preserved objects it
hadn't written itself, so the two paths could delete differently).

## v1.15.3 — 2026-07-18

### Fixed — false "checksum mismatch" on replicated delta objects (+ a silent corruption)

When a destination backend dropped a delta object's DeltaGlider metadata headers
(the same stripping that affected references), two things went wrong: the
post-copy check compared the source's real size against the destination's
*compressed delta* size and reported a bogus "truncation" that a re-run could
never clear; and — more seriously — a download of such an object served the raw
delta bytes instead of reconstructing the original (a corrupt file under a
success response). Both are fixed: the check now recognises the stripped-delta
case, and the copy **re-stamps the missing metadata** so the object stays
downloadable and correct.

### Changed — delete replication is now a faithful mirror

With delete replication enabled, the destination is now a faithful copy of the
source: **any** destination object not present at source is removed — including
objects written by other tools. Previously only objects this exact rule had
written were removed, so a destination could never fully converge. The
destination bucket must be **dedicated to the rule**; a bucket shared with
another writer is no longer a supported setup.

## v1.15.2 — 2026-07-18

### Added — each run shows which algorithm it applied

The run drawer now names how each copied object was moved, in plain language:

- **⚡ shipped as-is** — the delta bytes were copied verbatim, no decompress or
  recompress (the cheapest path; hover for the technical term).
- **↻ rebuilt** — decompressed from the delta and re-stored (recompressed or
  re-encrypted) at the destination.
- **→ straight copy** — a whole already-compressed object (image, video,
  archive) copied byte-for-byte.

Alongside the mix, **"saved &lt;N&gt;"** reports the egress that never crossed the
wire because deltas shipped as-is. This turns the run history into an honest
account of what the engine did, not just how many objects moved.

## v1.15.1 — 2026-07-18

### Fixed — replication no longer re-copies destinations with stripped metadata

A destination bucket whose objects were copied in with a tool that didn't
preserve S3 metadata (the DeltaGlider `x-amz-meta-dg-*` headers) would be
**re-replicated in full on every run** — the proxy couldn't read the
destination's logical size/hash, so a content-diff rule always saw a
"difference" and re-shipped, potentially gigabytes per run, forever.

- **The destination now self-heals on write.** When a replication copy lands in
  a prefix whose reference lost its metadata, the proxy re-stamps that metadata
  in place (the stored bytes are never touched, so nothing already there
  breaks). After one more pass the destination reads cleanly and the rule
  **converges** — byte-identical objects are skipped instead of re-copied. This
  also restores the destination as a usable backup (delta reconstruction needs
  that metadata).
- This affected pre-existing corrupt destinations regardless of version; it was
  never introduced by a release.

### Added — live reconcile progress in the Jobs screen

A running replication reconcile now shows what it's doing: the run drawer
displays **"scanning `<current folder>` · N folders done · M pending"** with a
live activity bar. A long comparison pass that is skipping already-replicated
objects (and therefore shows "0 copied") now reads as *working, and here* rather
than looking stuck.

## v1.15.0 — 2026-07-17

### Changed — replication reconciliation rebuilt as a streaming tree walk

The scheduled reconcile pass no longer spends hours "initializing" on large
buckets before copying anything. The old three-phase design (a full dual-tree
discovery pre-pass, then a flat copy sweep, then a third full destination
listing for deletes) is replaced by ONE directory-by-directory walk that
syncs each folder as it discovers it.

- **First copies start within seconds** of a run starting, regardless of tree
  size — discovery and copying are interleaved, with configurable parallel
  directory listings (`replication.dir_concurrency`, default 4).
- **Far fewer requests against the backend.** Listings run in lite mode
  everywhere (the per-page HEAD-enrichment sweeps are gone); a subtree missing
  on the destination is proven absent from the folder comparison itself, so
  its objects copy with zero existence probes. On a filesystem↔filesystem
  pair, an entire run — initial sync or converged re-check — issues **zero**
  per-object HEADs; on S3 backends only keys present on BOTH sides are
  HEAD-resolved, batched.
- **Delete replication is now per-directory.** A folder that reconciled
  cleanly can replicate its deletions even when the run stops early elsewhere
  (the old design only deleted after a perfect full pass), while keeping every
  safety layer: provenance marker, HEAD re-confirmation of source absence,
  and never touching foreign objects.
- **Resume is finer-grained.** The persisted cursor is now a position in the
  tree (scope-stamped to the rule's buckets/prefixes); a killed, paused, or
  budget-truncated run resumes exactly where it stopped, even mid-directory.
  On upgrade, the previous cursor format is discarded once and the next run
  starts a fresh (idempotent) pass.
- **Live progress**: the Jobs screen shows directories completed/pending for
  a running reconcile, and three new Prometheus counters
  (`deltaglider_replication_list_calls_total`, `..._head_calls_total`,
  `..._dirs_completed_total`) make the walk's I/O auditable.
- The walk core is a pure state machine with a model-based property-test
  suite (action-set equivalence against a naive global diff, crash-cut resume
  equivalence, page-size invariance, never-false-delete, cursor monotonicity,
  budget convergence, degrade-mode equivalence).

### Fixed

- **Kill/pause/lease-loss now interrupt a replication run promptly at any
  phase.** Two driver bugs found while stress-looping the integration suite:
  control checks could go dead for the remainder of a run after listings
  finished, and a config-DB lock could be handed to a suspended poll future,
  freezing every DB user in the proxy (jobs API, heartbeat, kill) until
  restart.
- **Filesystem delimiter listings no longer hide dot-directories** (e.g.
  `.well-known/`): they were invisible as folders while their objects were
  reachable directly — now consistent with flat listings and the S3 backend.
  Dot-files (internal temp namespace) stay hidden; `.dg` stays internal.
- **Keys with an empty path segment (`a//x`) now replicate to their true
  destination key.** The per-object rewrite used by the old pass collapsed
  the doubled slash (`a//x` and `a/x` fought over one destination key); the
  walk maps prefixes verbatim. Pre-existing collapsed copies become
  rule-owned orphans that a delete-enabled rule converges away.

## v1.14.1 — 2026-07-16

Two operability fixes from production issue reports.

### Fixed

- **`/_/ready` no longer flips to a paging 503 on a brief backend blip** (#62).
  The readiness probe's backend check is now retried with a tunable per-attempt
  timeout (`DGP_READY_TIMEOUT_SECS`, default 3) and retry count
  (`DGP_READY_RETRIES`, default 2) — it reports not-ready only if every attempt
  fails, so a short storage-provider latency spike (e.g. object-storage tail
  latency) doesn't mark an otherwise-healthy edge out of rotation. Point load
  balancer **readiness** checks at `/_/ready` and **liveness** at `/_/health`.
- **A bucket declared in `storage.buckets` on a filesystem backend is created at
  startup** (#63), so its first write no longer returns `NoSuchBucket` before an
  explicit `CreateBucket`. Declared intent only: implicit bucket creation on the
  write path stays refused, and remote S3 buckets are never auto-created.

## v1.14.0 — 2026-07-10

The completion of the correctness/security review begun in v1.13.0 — the
remaining edge-case findings, all fixed with regression tests. Multi-instance
deployments and shared-host installs get the most benefit.

### Fixed — data & integrity

- **Multipart uploads verify each part's content at completion**, so a part file
  tampered with on disk (shared-host attack) is rejected instead of stored.
- **A streamed upload with an unexpected size is rejected** instead of stored
  short, and a garbled backend error can no longer crash the notification
  dispatcher.
- **A deleted object can't be resurrected** by a leftover storage variant, and an
  object addressed with an extra leading slash shares one cache entry.
- **A backend returning HTTP 429** (Backblaze B2, Cloudflare R2) is treated as a
  transient throttle, not a hard error.

### Fixed — multi-instance / jobs

- **Run-now, verify, and delete on a replication rule now see a run in progress
  on another node** (when cluster coordination is on), preventing double-runs and
  deleting a rule mid-run.
- **A stuck replication consumer no longer makes the event log grow forever**, and
  a fully-throttled small batch now backs off instead of grinding.
- **A killed replication run no longer mis-marks a successfully-copied object** as
  failed.
- **A migration's source cleanup no longer stops early** when it hits a page of
  folder markers, and a concurrent large upload's parts aren't swept by the
  periodic cleanup.

### Fixed — config & correctness

- **Values containing `$` round-trip correctly** through save/reload, applying a
  redacted export can't create a passwordless user or provider, and editing a
  masked URL list won't restore the wrong secret.
- **Deleting an OAuth provider on one node removes it everywhere**, and streaming
  transfers account for their temporary disk so heavy concurrency can't exhaust
  it.
- Several smaller hardening fixes (codec watchdog false-kills, backend recovery
  after a cancelled probe, parity conflict timestamps).

## v1.13.0 — 2026-07-10

A correctness-and-security hardening release. A deep review of the codebase
turned up a set of data-loss, data-corruption, and authorization-bypass bugs
in edge cases (concurrent config edits, cancelled uploads, slow backends,
rejected config applies); every one is fixed with a regression test.

### Fixed — data loss & corruption

- **Concurrent admin edits no longer silently lose a user.** Creating two
  users in quick succession could make one of them vanish everywhere (the
  config-DB sync path clobbered a just-committed change with an older copy).
  Same-node syncs are now serialized.
- **A slow upload to a remote backend no longer loses its data.** A large
  multipart upload whose final store ran longer than the cleanup timeout could
  have its temporary parts deleted mid-store, permanently failing the upload on
  retry. In-flight stores are now protected from the cleanup sweeper.
- **Background copies no longer race a re-encryption/migration job.** A
  replication or lifecycle copy in flight when a maintenance job started could
  be overwritten with stale bytes (or lost after a migration flip). Those
  copies now register with the maintenance write-gate so the job waits for them.
- **A dropped connection no longer wedges a bucket's maintenance jobs.** A
  client disconnecting mid-write used to leak an internal counter, making every
  later re-encrypt/migrate on that bucket time out until a restart. The counter
  is now released even on cancellation.
- **A just-created bucket appears immediately in the next listing** even under
  a concurrent listing refresh (a race could hide it for a few seconds).
- **A backend's encryption key survives a config export→edit→apply round-trip**
  — it was being silently stripped, which could leave historical objects
  unreadable and new writes unencrypted.

### Fixed — security & authorization

- **A rejected config apply no longer leaks a public prefix.** An apply that
  failed its IAM validation could still publish a public-read prefix (serving
  objects anonymously) while reporting "no change." Validation now runs before
  any change is committed.
- **Prefix-scoped and IP-scoped Deny rules are enforced on batch deletes and
  browser (form-POST) uploads** — both paths previously skipped the per-object
  authorization check, defeating carve-out and source-IP conditions.
- **A revoked session is dropped from memory immediately**, and a compromised
  key can no longer be un-revoked by a concurrent config sync.
- **A quota can no longer be bypassed** by a corrupt object-size reading that
  overflowed the usage total, and a truncated streaming upload is now rejected
  instead of stored as a complete (short) object.

- **A run whose process died within its lease TTL no longer shows "running"
  forever.** The boot-time zombie scan spared any `running` row whose leader
  lease still looked live — but a process that dies right before a restart
  leaves exactly such a lease behind, so its run dodged the (boot-only) scan
  permanently. Boot now lapses every local lease first: the coordination
  tables are node-local, so a lease found at boot can only belong to a dead
  process of this node. Applies to replication and lifecycle.

### Fixed — config apply

- **Changes to passthrough size limit, codec concurrency, TLS, and the config
  sync bucket now take effect (or clearly warn a restart is required)** instead
  of being reported as applied while silently doing nothing.

### Fixed — additional hardening

- **A backend rate-limiting with HTTP 429** (Backblaze B2, Cloudflare R2) is now
  treated as a transient throttle (back off and retry) instead of a permanent
  500.
- **The event-notification dispatcher no longer crashes** on a backend error
  message that happened to contain a multi-byte character at a truncation point.
- **Applying a redacted config export to a fresh instance** now fails clearly if
  a new user or OIDC provider has no secret, instead of creating identities that
  can never authenticate.
- **Objects addressed with an extra leading slash** (`/key` vs `key`) no longer
  leave stale cached metadata after a delete.
- **Streaming delta transfers account for their temporary disk correctly**, so
  many concurrent large transfers can't exhaust the spool area.
- Editing a masked webhook/Slack URL list no longer risks restoring the wrong
  saved secret, and internal object keys no longer trigger user webhooks.

## v1.12.4 — 2026-07-09

The "plays nice with throttled backends" release: batched HEAD sweeps with
circuit breakers, adaptive client-side rate limiting, replication runs that
back off instead of grinding a throttled key list — and a job drawer that
shows WHAT is copying (name + size), so a slow counter reads as honest work.

### Fixed

- **HEAD sweeps stop instead of grinding a throttled backend.** Listing
  enrichment now runs its per-object HEAD lookups in batches of 10 (down
  from 50 concurrent) and aborts the sweep when a batch comes back mostly
  `503 SlowDown` — the remaining objects render with their listing
  metadata. Deltaspace savings scans keep full coverage but log throttle
  counts.
- **The job drawer shows WHAT a replication run is copying.** An active
  run now lists its in-flight objects (name, size, started) above the
  tabs — a counter sitting on "1 copied" for 30 minutes reads as honest
  work on a 4 GB tarball instead of a hang. Live view, top 3 largest,
  refreshed by the existing 2s poll.
- **Background jobs stop hammering a throttled backend.** A replication
  run now aborts (and backs off to the rule's cadence) when a whole page
  of copies is rejected with `503 SlowDown`, instead of grinding the
  remaining key list — the cursor resumes where it left off. Verify's
  HEAD-resolution runs in batches of 10 (down from 50 concurrent) and
  marks the remaining keys unresolved (honest partial audit) when a whole
  batch fails transiently.
- **The S3 client uses adaptive retry.** One throttle response now
  rate-limits every subsequent request on that backend client (HEAD
  bursts, listings, replication reads) via the AWS SDK's client-wide
  adaptive rate limiter, instead of each call site independently
  hammering a struggling backend.

## v1.12.3 — 2026-07-09

A network-hygiene patch, prompted by a Hetzner `SlowDown` throttling episode
whose RCA surfaced how chatty a bucket refresh really was.

### Fixed

- **One upstream `ListBuckets` per backend per refresh, not two.** The browser
  fires the S3 bucket list and the backend-origins lookup back-to-back; the
  routing layer now serves a listing fetched within the last 5 seconds without
  re-probing upstream (`DGP_BACKEND_LIST_FRESH_SECS`, `0` disables). Creating
  or deleting a bucket through the proxy invalidates the window immediately,
  so read-after-write stays exact. Stale rosters still back the
  unavailable-placeholder path during outages.
- **Five UI components no longer fire five independent bucket listings.** The
  sidebar, destination picker, analytics, scan card, and permission editor now
  share one in-flight request and a short-lived result; the explicit refresh
  button and bucket create/delete bypass the cache.
- **Alt-tabbing back no longer bursts the admin API.** React Query's
  focus-refetch re-fired every active query on each window focus; it's off —
  live data is covered by the explicit pollers.
- **The idle bucket-maintenance poll runs 4× less often** (60s instead of 15s
  when no job is running; still 2s while one is active).

## v1.12.2 — 2026-07-09

The "feels alive" release: the golden-roadmap UX waves (verify progress that
never looks dead, first-press Back button, deep-linkable admin views, plainer
copy, a virtualized object table), a listing memory fix, community-contributed
deny-path metrics + an IAM secret-preservation fix, and the three maintenance
commits that accumulated after v1.12.1 (SigV4 single-verification, dead-backend
listing cooldown, replication-target alias hardening).


### Added

- **Every admin view is now deep-linkable.** The job drawer, metrics view
  toggle, setup wizard step, file preview, user/group selections, and all
  modals (YAML import/export, full-IAM, inspector, destination picker) push
  their state to the URL query string. Share a link, bookmark it, or use
  Back/Forward — the UI restores to the right place. Modals close on Back
  button; direct-loaded deep links open the overlay and close safely without
  walking out of the SPA.

- **Denied requests now show up in Prometheus.** Admission-rule and IAM
  authorization 403s short-circuit before the metrics middleware, so they were
  invisible to `deltaglider_http_requests_total`. Both deny paths now record
  the sanitized counter (method/status/operation). Contributed by @skel84.
- **The object table is virtualized.** Only the visible rows render in the
  DOM (previously up to 500), the body height fits the viewport, and the
  pagination bar stays visible. Keyboard navigation scrolls via the table's
  native `scrollTo`.
- **Loading states show motion everywhere.** Bare "Loading…" labels in the
  webhook, audit, buckets, outbox, and dashboard panels are replaced with the
  shared spinner/skeleton primitive.

### Fixed

- **Verify progress bar no longer looks dead on large scans.** A four-part
  fix: the server now flushes parity progress on a 250ms wall-clock throttle
  (not just per-page), the UI polls verify status at 800ms (not the generic
  2s), the first progress frame is no longer stuck on "Starting scan…", and
  a reusable `useTweenedCount` hook adds a smooth count-up animation that
  honors `prefers-reduced-motion`.
- **First browser Back no longer swallowed.** The SPA router's `skipNext`
  flag was armed on every `pushState` but `pushState` never emits `popstate`,
  so the flag sat armed and ate the first real Back press. The flag is
  removed entirely — Back works on the first press.
- **Login no longer double-fires on Enter.** A synchronous `useRef` guard
  replaces the async `useState` check, so `onPressEnter` and the button
  `onClick` in the same tick can't both pass the guard.
- **Renaming a job no longer spams browser history.** The drawer's rename
  retarget now uses `history.replaceState` instead of `pushState`, so typing
  5 characters doesn't create 5 Back entries.
- **Invalid `?tab=` on a shared job link no longer renders a blank drawer.**
  The tab is clamped to the tabs that exist for that job kind.
- **Inspector close on a direct-loaded `?object=` link no longer walks out
  of the SPA.** The close handler now uses the direct-load-safe overlay
  pattern: `history.back()` if we pushed the entry, `replaceState` if it
  was loaded from a shared link.
- **Setup wizard no longer offers "Save and start" over empty config after
  a refresh.** The step is forced to 0 when form state is initial; the
  `?step=` deep-link only applies to in-session Back/Forward.
- **Savings chip no longer hides genuine sub-1% savings.** The zero-guard
  now checks the raw float from the server, not the integer-floored display
  value.
- **Hidden tabs no longer waste network requests.** Two unguarded 30s
  `setInterval` pollers (bucket scan card, analytics section) are routed
  through `useVisiblePolling`, which stops polling on hidden tabs and fires
  an immediate refresh on tab return.

- **Delimiter-less LIST no longer materializes the whole prefix.** A
  ListObjectsV2 without a delimiter fetched every key under the prefix into
  memory before cutting one page out of it. The S3 backend now pages natively
  with a provably-safe early exit (the completeness horizon accounts for
  `.delta`-suffix collation — prefix-sharing names like `v1`/`v1.2` were the
  hard case, validated by brute-force simulation).
- **Applying an exported config no longer wipes IAM user secrets.** The
  document export deliberately redacts `secret_access_key` to an empty
  string; the declarative reconciler treated that as a rotation to an empty
  secret and broke every user's credentials. Empty now means "keep the
  existing secret", matching the field- and section-level admin paths.
  Contributed by @skel84.
- **The bootstrap login hint speaks plainly.** "Deployment-level access for
  first run and recovery" → "For first-time setup and recovery".
- **Replication-target buckets can't be written via their unconfigured alias.**
  A client PUT to a marked bucket's real (alias) name — the one discovered by
  cross-backend head-probe, not the configured virtual name — bypassed the
  single-writer guarantee. The proxy now indexes every marked bucket's real
  storage name and blocks writes that resolve onto protected storage, while
  still exempting names with their own explicit backend route.

- **A dead backend no longer hangs bucket listings.** After the parallel
  fan-out, one unreachable backend still cost a connect timeout (up to 10s) on
  every ListBuckets refresh. A per-backend failure cooldown
  (`DGP_BACKEND_LIST_COOLDOWN_SECS`, default 30) now skips a backend that just
  failed a listing — serving from last-known-good, flagged unavailable — and
  each listing call is bounded by `DGP_BACKEND_LIST_TIMEOUT_SECS` (default 5).

### Changed

- **Clearer labels throughout the admin UI.** "Bootstrap password" → "Admin
  password", "Storage footprint" → "Storage used", "Trace" → "Rule tester",
  "Delta efficiency" → "Compression health", "Admission rules" → "Request
  rules", "Event outbox" → "Event log". Six verbose verify descriptions
  replaced with plain language. Rust denial messages softened to
  human-readable text. Product docs updated to match.
- **Natural sort everywhere.** Bucket names, object keys, and rule lists now
  sort naturally (`v2` before `v10`) via a shared `numericCompare` helper.
- **Consistent error display.** All 58 `e instanceof Error` sites across 25
  files replaced with a shared `normalizeUiError` helper.
- **Config warnings use human-readable text.** `Config::check()` warnings
  no longer leak the internal field name `replication_target_only`.
- **SigV4 is verified once, not twice.** The redundant outer axum signature
  verifier (~380 LOC of hand-rolled canonical-request + HMAC) is deleted; s3s
  is now the sole SigV4 authority. The outer middleware resolves identity only
  (access-key → user) and keeps replay detection, rate-limiting, and anonymous
  public-prefix minting. s3s rejects forged signatures — header, presigned, and
  chunked streaming — before any handler runs. A valid-AKID/wrong-secret
  forgery is still 403'd but no longer feeds the outer brute-force lockout
  (HMAC-guessing is infeasible; locking on it would let an attacker DoS a
  victim's key). Credential-enumeration lockout is unchanged.

## v1.12.1 — 2026-07-08

A hardening release from a full adversarial review of the last several versions.
No new features; correctness and safety fixes throughout.

### Fixed

- **Verify no longer flags a healthy mirror as broken.** On same-backend
  mirrors, some correctly-replicated objects could show up as a permanent
  "checksum mismatch" that no re-run could clear. Verify now compares the same
  logical checksum in every case (reading it straight from the listing when the
  backend allows, so it stays download-free), and the progress bar climbs
  smoothly to 100% instead of overshooting or freezing.
- **A temporarily-unreachable backend no longer hides buckets.** Buckets on a
  backend that's throttling or down now stay listed (flagged unavailable) even
  when they aren't explicitly pinned to that backend, and the bucket list
  survives a full outage instead of collapsing to an error. A throttled backend
  now returns a proper "slow down" signal so clients back off, rather than an
  error clients treat as permanent. The UI also stops trying to browse, scan,
  or copy into buckets it knows are unavailable.
- **Storage migration can't strand the proxy.** Migrating a bucket onto a
  backend that doesn't support the required safety guarantees is now refused up
  front, instead of succeeding and then failing to start on the next restart.
- **Backend capability detection is more robust.** The check that decides
  whether a backend is safe for multi-instance use no longer misreads unrelated
  details (an endpoint port, a request id) as a failure, and never leaves a
  stray probe object behind in your buckets.
- **Browser (form) uploads honor the full upload policy.** An upload whose
  signed policy doesn't constrain the object key is now rejected, matching AWS
  behavior, so a leaked upload signature can't be reused to write elsewhere.
- **Replication mirrors are protected from accidental deletion.** A
  replication-target bucket can no longer be created or deleted through the S3
  API by clients.

### Changed

- Faster bucket listings when multiple backends are configured (queried in
  parallel), and clearer error detail when a backend can't be reached.

## v1.12.0 — 2026-07-06

Verifying a replication mirror now shows real motion, and a pure 1:1 mirror
verifies without downloading anything.

### Added

- **Verify shows live progress.** While a parity recompute runs, the panel now
  shows a scanned-object count that ticks steadily plus an objects/sec rate, and
  a determinate progress bar once the total is known — instead of a spinner that
  gave no sense of movement.
- **Pure mirrors verify with zero downloads.** When source and destination use
  the same encryption and compression (a plain 1:1 mirror), Verify now compares
  the stored object size and etag straight from the bucket listing — no
  per-object metadata fetches. The verdict reads honestly as "exact copies (same
  stored size + etag)", and the footnote says the check used the listing, not a
  checksum download.

### Changed

- **Verify picks its strategy per rule.** A mirror that re-encrypts,
  re-compresses, or re-deltas at the destination (so the stored bytes
  legitimately differ) still uses the full logical-checksum comparison — that
  path is unchanged. Only genuine byte-for-byte mirrors take the cheap
  listing-only path, so an encrypted or transformed destination is never falsely
  flagged as mismatched.

## v1.11.0 — 2026-07-05

The bucket list never lies about what exists when a backend is unreachable.

### Fixed

- **A temporarily-unreachable backend no longer empties or silently truncates
  the bucket list.** When a storage backend returns errors (a provider
  503-throttling, a connection failure), its buckets used to vanish from the
  list — and if every backend was erroring, the list came back empty, which the
  UI showed as "create your first bucket" with a clean console. Now: if *all*
  backends fail, the listing returns an error (the UI shows a distinct
  "couldn't load buckets" state with retry, not an empty one); if *some* fail,
  the reachable buckets are still listed.

### Added

- **Unreachable buckets stay visible, flagged and explained.** A bucket whose
  backend is temporarily down is now listed (greyed, non-clickable, with an
  "unavailable" badge) instead of being dropped — sourced from the configured
  routing table so the roster stays complete. Hovering it shows the **verbatim
  backend error** (e.g. the raw `503 SlowDown`), so operators see exactly why a
  bucket is dark rather than assuming it disappeared.

## v1.10.0 — 2026-07-04

Safe non-CAS backends (Backblaze B2 as a cheap replication target), automatic
replication failover across instances, and a hardened browser upload path.

### Added

- **`replication_target_only` bucket marker.** Mark a bucket a
  replication-destination-only mirror: client writes (PUT, DELETE, multipart,
  copy-into, browser uploads, admin bulk copy/move/delete) are refused with
  403 so replication stays the single writer. This is what makes a backend
  without conditional-write support (e.g. Backblaze B2) safe to host a mirror —
  reads are unaffected, and prefixes can still be published read-only. See the
  new how-to, [Using non-CAS backends safely](https://deltaglider.com/docs/how-to/backend-capability-validation).
- **Backend conditional-write validation.** When multi-instance mode is active
  (a `config_sync_bucket` is set), the proxy probes every S3 backend that hosts
  a client-writable bucket at startup and refuses to boot on one that doesn't
  enforce conditional writes (a data-corruption trap under concurrent writes).
  A runtime `/config/apply` that would create the same situation is rejected.
  Verdicts surface in the admin GUI's Backends panel; every enforcement message
  links to the troubleshooting doc.
- **Automatic replication failover across instances.** With a CAS-capable
  coordination bucket, replication rules elect a single leader per rule via an
  S3 lease object; a dead leader's lease lapses and a peer takes over
  automatically — no double-run, no shared database required. Single-instance
  deployments keep the node-local lease (zero S3 traffic).

### Fixed

- **Hardened the browser form-POST upload path.** Closed a bucket-name path
  traversal (an unvalidated bucket segment could escape the storage root),
  routed failed upload signatures through the same per-IP brute-force limiter
  and audit ring as every other auth surface, and now reject form fields not
  covered by the signed policy (AWS's "every field must have a condition"
  rule). The signature/policy verification itself was audited clean.

### Docs

- New troubleshooting guide for backend capability validation; corrected stale
  HA/multi-instance claims across the README, product docs, and code comments
  to reflect the shipped cross-instance replication lease.

## v1.9.6 — 2026-07-03

Verify reliability + a Jobs-table icon fix.

### Fixed

- **A crashed Verify audit no longer shows "running" forever.** A verify
  (parity) audit runs as a background task that settles its own status when it
  finishes. If the proxy was killed mid-audit (or a re-launched audit crashed
  again) with no restart afterward, the row stayed stuck on `running` — the
  Jobs → Verify tab polled a spinner indefinitely, which looked like an
  extremely slow scan. The status read now self-heals: a `running` row whose
  background lease has expired (a live audit renews it continuously) is
  recognised as dead and settled to `failed`, without needing a restart.
- **Distinct icon for "Run now" vs "Resume".** After the Jobs actions went
  icon-only, a paused rule showed two identical play carets (Resume and Run
  now). Run now now uses a circled-play icon.

## v1.9.5 — 2026-07-02

Jobs-screen usability fixes.

### Fixed

- **Replication and lifecycle glob fields accept multiple lines again.** The
  Include/Exclude glob editors silently ate the Enter key — a controlled
  round-trip stripped the trailing blank line on every keystroke, so you could
  never start a second line. They now hold the raw text while you edit and only
  normalise on blur.
- **The Jobs table is cleaner and responsive.** Removed the segmented per-cell
  underlines (one row separator now), stopped the Scope and rule-name columns
  from wrapping (single-line with a full-text tooltip), and made the row actions
  icon-only so a job row no longer overflows; it collapses to readable cards on
  narrow screens.
- **The Verify "Differences" panel no longer repeats itself.** The WHY column
  showed the same cause twice (a wrapping amber block plus a duplicate grey
  line); it's now one compact verdict chip and a single cause line. The FIX
  column's guidance no longer looks like a clickable button.
- **The "New job" menu closes when you pick a type**, and opening a draft rule
  that was already discarded or renamed closes cleanly instead of flashing
  "this job no longer exists".

## v1.9.4 — 2026-07-02

Admin-UI simplification, a leaner CI pipeline, and wider property-test coverage.

### Changed

- **Admin pages simplified to their essentials.** Config panels now share two
  content widths instead of a dozen ad-hoc ones; the System "Request limits"
  fields dropped their per-field restart badges and environment-variable boxes
  for a single help line; the "data lives in the encrypted DB, not YAML" banner
  on Users/Groups/External-auth shrank from a three-fact block to one quiet
  line; Credentials and Backends copy is plainer with YAML keys as hover chips.
- **Dashboard leads with headline KPIs.** The Monitoring view shows 9 always-
  useful cards up front and tucks 11 deep-telemetry charts behind a default-
  closed "Detailed telemetry" toggle, so a fresh install no longer opens onto a
  wall of empty graphs.
- Removed duplicate in-panel headers on Event delivery, Trace, and Audit log
  (the page title already names them).

### Internal

- **CI is faster and leaner.** The UI bundle and release binary are now built
  once and shared as artifacts instead of being rebuilt in ~8 and ~3 jobs; the
  non-gating coverage and supply-chain (deny/audit) jobs moved to the nightly
  workflow, so the PR gate is correctness-only. E2E, docs, and config-schema
  jobs dropped several minutes each.
- **Wider property-test coverage** on the pure validators — bucket-key paths,
  the IAM method→action classifier (with a security invariant that mutating
  methods never map to read-only actions), public-prefix normalization, and
  replication key rewriting.
- Documentation refreshed to match the current admin UI and corrected config
  defaults (`DGP_CACHE_MB` 100 MB, `DGP_CODEC_CONCURRENCY` num_cpus × 4).

## v1.9.3 — 2026-07-01

Security + data-integrity fixes from an adversarial code review, plus the
non-blocking run-now the copyHzToBackup incident called for.

### Fixed

- **Config-DB recovery no longer destroys the IAM database (data loss).** After a
  bootstrap-password mismatch, a second unattended restart could overwrite the
  preserved backup (`deltaglider_config.db.bak`) with the empty database created
  on the mismatch boot — permanently losing IAM users, groups, and OAuth
  providers. The boot backup now refuses to clobber an existing `.bak`, and
  recovery is read-only (it returns the correct hash for you to set, rather than
  writing hidden state that led into the loop).
- **The bootstrap-hash sidecar is created private (0600) in one step.** It was
  written world-readable then chmod-ed, leaving a brief window in which a local
  user could read the SQLCipher key on a shared host.
- **Event-outbox "purge failed" can no longer drop unconsumed replication events.**
  The outbox is a shared stream that event-driven replication also reads; the
  failed-row pruner and the operator purge now respect the replication cursor
  floor (the purge refuses with a clear message when failed rows still sit above
  it), and failed rows age out even when delivered-retention is 0.
- **Killing a run is settled reliably.** A kill arriving in the gap between the
  final cancel check and the run settling could be overwritten by a "succeeded"
  status; the check and the settle now happen under one lock.
- **Deleting a replication rule with a run in progress is refused** (409 "kill it
  first") instead of purging the running worker's state out from under it.
- **`run-now` returns immediately (202) instead of hanging the request** for the
  whole replication — a multi-GB sync no longer blocks the admin call. Progress
  shows in the jobs list. `run-now` also runs a disabled or paused rule as a
  deliberate one-off (labelled "Run once") without re-enabling it.

### Added

- **Cross-instance session revocation.** Force-logging-out a user (the
  compromised-key escape hatch) now takes effect on every instance, not just the
  one serving the request — a synced revocation table is consulted on every auth
  check. (Killing a running replication job remains instance-local under a
  non-sticky load balancer — the UI/response now say so.)

## v1.9.2 — 2026-07-01

Replication performance + the kill/responsiveness fixes that an
empty-destination copy exposed in production.

### Added

- **Directory-aware replication (prefix-tree destination oracle).** Replication
  now descends the destination and source prefix trees like directories instead
  of flat-listing every key. A destination subtree that doesn't exist is proven
  absent from a single common-prefix probe, so its entire source subtree is
  bulk-copied with **zero per-object destination HEAD requests**. A copy to an
  empty or sparse destination no longer spends minutes "thinking" before it
  starts copying — an empty destination costs one list call. `SkipIfDestExists`
  rules now decide from the listing alone and never issue a per-object HEAD, even
  against a fully-populated destination.

### Fixed

- **Copy to an empty/sparse destination was pathologically slow.** The planner
  issued one destination HEAD per source object just to discover the object was
  absent (it always copies when missing, under every conflict policy) — minutes
  of wasted round-trips against a remote backend. Replication now lists the
  destination once and only HEADs keys that actually exist.
- **A running replication job could not be killed while it was planning.** The
  kill check only ran during the copy phase, so a run wedged in the per-page
  list/plan phase ignored the operator's Kill until it reached a copy
  checkpoint. The kill is now honored at every page boundary.
- **A killed run kept showing as "running" and a second Kill returned 409.** The
  Jobs list read the rule's last-finished status while Kill flips the in-flight
  run-history row to "cancelling" immediately — so a killed-but-not-yet-settled
  run is now correctly shown as "cancelling" instead of a stale "running".

## v1.9.1 — 2026-06-30

A hardening release for the v1.9.0 replication job controls (kill/delete), plus
three operator recovery hatches surfaced by an adversarial review.

### Fixed

- **Killing a run no longer leaks a multipart upload.** A killed replication run
  dropped the in-flight copy future without aborting the destination multipart
  upload, leaving it dangling on backends that don't garbage-collect incomplete
  uploads (e.g. Backblaze B2). The abort now runs on the cancellation path too.
- **A cancelled run is settled authoritatively.** A kill requested while the last
  page was draining could be overwritten by a success status; and a crash between
  the kill and the run settling left the row stuck `cancelling` forever. The
  `cancelling` state is now honored at settle time and reconciled at boot.
- **Deleting a replication/lifecycle rule can't resurrect it.** A persist failure
  during delete left the in-memory and on-disk config out of sync, so the deleted
  rule reappeared on the next restart. Delete now rolls back cleanly on failure,
  skips a needless engine rebuild, and purges the rule's DB rows in one
  transaction.
- **Fail-fast destination detection now matches real failures.** The "destination
  unusable" fast-abort missed the actual Backblaze B2 over-cap / dead-credential
  error shapes and could over-eagerly abort a healthy run on a stray token. It
  now recognizes the real shapes, only aborts when an entire page copies nothing,
  and backs off to the rule's normal cadence instead of re-firing every minute.
- **Lifecycle rules no longer show a non-functional Kill button** in the Jobs UI
  (kill is replication-only); killing a run now asks for confirmation.

### Added

- **Admin session revocation.** A new Access › Sessions page lists live admin
  sessions and lets an admin force-logout a single session or every session of a
  given access key — the escape hatch for a stolen cookie or a rotated key,
  without restarting the proxy.
- **Event-outbox failed-row purge.** Failed delivery rows (retries exhausted) are
  now aged out automatically and can be purged on demand from the Event outbox
  page, so a dead webhook/Slack target can't grow the database unbounded.
- **Config-DB recovery auto-unlocks on restart.** When the bootstrap password
  mismatches the encrypted config DB, a successful recovery now persists the
  recovered hash so the next restart comes up unlocked — no manual env wiring.

## v1.9.0 — 2026-06-30

### Changed (BREAKING)

- **Replication: removed the `source-wins` conflict policy; added `content-diff`.**
  `source-wins` copied every object on every reconcile sweep unconditionally — it
  could never converge on a recurring rule (the rule re-shipped the entire bucket
  forever). It is replaced by `content-diff`, which keeps the destination an exact
  mirror by copying **only when the bytes differ** (size differs, or both sides
  carry a logical SHA-256 and those differ) and skipping byte-identical objects —
  so the rule converges and a healthy sweep eventually copies nothing. **A config
  carrying `conflict: source-wins` is now rejected at load** (`unknown variant
  'source-wins', expected one of 'newer-wins', 'content-diff', 'skip-if-dest-exists'`);
  switch such rules to `content-diff` (same "dest = source" intent, without the
  re-ship).

### Added

- **Lifecycle rules are validated at config time and rejected if they can never
  run.** A delete/transition rule missing (or with an invalid/out-of-range)
  `expire_after`, a retain-newest `count: 0`, an empty transition destination
  bucket, a malformed glob, or a duplicate rule name is now a **fatal config
  error (400)** on every path — `config apply`/`validate`, the admin section PUT
  (the GUI Storage/Jobs editor's save), and `config lint` — instead of being
  accepted as a warning and then failing every scheduler tick.

### Fixed

- **Replication now honors pause mid-run.** Pausing a rule while a sweep was in
  flight previously had no effect (the flag was only checked when *starting* a
  run), so a long run kept going and lingered as "running". The worker now
  re-checks the pause flag at every page boundary, stops promptly, preserves the
  cursor for resume, and settles the run as terminal.
- **Lifecycle run-now/preview on an invalid rule returns 400 without recording a
  spurious FAILED run row.**
- **Security: an unverified email can no longer bootstrap a group grant via a
  `claim_value` rule keyed on the `email` claim** — that path read the same
  attacker-controllable value as the `email_*` rules and is now gated identically.
- **Hardened object-timestamp handling**: a missing `dg-created-at` resolves to
  the object's stable S3 `LastModified` instead of a fresh `now()` (and the
  parser now accepts timezone-offset / lowercase-`z` timestamps), removing a
  class of spurious re-reads.
- **HA state consistency**: a replication rule whose process died mid-run is now
  marked `failed` in its state row on boot (was left showing "running"), and the
  crash-recovery zombie-run scan is lease-aware so it never resurrects a run a
  live peer still holds.

## v1.8.3 — 2026-06-29

### Fixed

- **Verify tab showed stale results as if live during a re-verify.** While a
  re-verification was running, the panel kept displaying the previous run's
  full verdict (difference counts, breakdown chips, "Checked Nh ago") with only
  a small "Re-verifying…" button to hint it was out of date — easy to mistake
  the old numbers for the current state. A re-verify now shows a prominent
  progress banner (live scanned count + Cancel) and dims the prior result,
  clearly labelled as the previous verdict being refreshed.

### Changed

- **Polished the verification wait screen.** The first-run/in-progress state is
  now a framed panel matching the verdict's visual language — a pulsing shield
  halo, the live objects-scanned count, an indeterminate progress bar, and a
  reminder that the scan runs in the background — instead of a bare spinner.

## v1.8.2 — 2026-06-29

### Fixed

- **Job-drawer Runs/Failures/Verify lists collapsed to a sliver.** In the Jobs
  drawer, the record list shrank to its content width instead of filling the
  drawer, and the outcome meter inside it collapsed — the proportional track
  disappeared and the outcome text clipped to a few characters (`run…`,
  `459…`), readable only by hovering for the tooltip. The list now fills the
  available width and the meter renders in full (dot · track · label).

## v1.8.1 — 2026-06-29

### Fixed

- **Mobile horizontal overflow across the admin UI.** Every admin settings page
  (all 15 routes) could scroll sideways on a phone, clipping chips, buttons, and
  table columns. Root cause was flex containers — the content pane and the
  Ant Design `<Layout>` chain — defaulting to `min-width: auto`, so a single wide
  row or fixed-width table widened the whole shell past the viewport. Fixed
  systemically (`min-width: 0`) plus per-panel wrap fixes; dense diagnostic
  tables (Audit, Event Outbox) now scroll within their own card. The
  Users/Groups/Authentication master-detail split stacks vertically on narrow
  screens. Verified at a 380px viewport with zero page-level horizontal scroll.
- **Jobs and Verify-findings panels are now mobile-friendly** — the Verify results
  table reflows to stacked cards, and the Jobs list drops its duplicate header.
- **The unsaved-changes bar no longer hides behind the Jobs drawer** — it now
  floats above the drawer where replication/lifecycle rules are edited, so Apply
  stays reachable.

## v1.8.0 — 2026-06-29

### Security

- **Spoofable client IP via `X-Forwarded-For` is now gated behind a trusted-proxy
  allow-list.** When `DGP_TRUST_PROXY_HEADERS=true` (the documented reverse-proxy
  setup), the proxy previously trusted the first `X-Forwarded-For` element
  verbatim — letting any client forge the IP used for `aws:SourceIp` IAM
  conditions and admission `source_ip` rules. The new `DGP_TRUSTED_PROXY_CIDRS`
  lets you list the CIDRs of your real proxies; `X-Forwarded-For` is then honored
  **only** from a trusted peer and parsed right-to-left (the rightmost
  non-trusted hop is the real client). Default behavior is unchanged
  (`DGP_TRUST_PROXY_HEADERS=false` still ignores the header); operators behind a
  proxy should set the CIDR list to close the spoofing window.
- **SSRF guard now resolves DNS.** Outbound URLs (OIDC issuer/JWKS/token,
  webhooks) were checked only as literal IPs, so a hostname whose DNS record
  pointed at `169.254.169.254` or a private range passed. A connect-time resolver
  on the OIDC and webhook clients now re-checks the **resolved** address and
  fails closed. Note: an OIDC issuer or webhook on a private/internal address is
  now rejected — set it to a publicly-resolvable host, or reach out if you need
  an internal-network escape hatch.

### Added

- **Replication "Verify" (parity audit) is now a fast, server-side background
  job.** Verifying that a replication mirror is byte-identical used to run
  synchronously in the request (HEAD-per-object every time) and lived only in the
  browser — navigating away recomputed it from scratch. It now runs as a
  background job whose result is **persisted server-side** (survives navigation
  and proxy restart), with a **persistent per-object cache** so re-verify is
  HEAD-free, plus **live progress** and a **Cancel** button. Exposed at
  `GET/POST /_/api/admin/jobs/:id/verify` (+ `/verify/cancel`).
- **Readiness probe at `/_/ready`.** `/_/health` is now liveness-only (fast, no
  I/O) and honest about it; the new `/_/ready` actually probes the storage
  backend (bounded by a 3s timeout) and the config DB, returning `503` when not
  ready. Point your load balancer's readiness check at `/_/ready`.
- **Multi-instance / HA contract is documented.** `CLAUDE.md` now states plainly
  which planes are shared across instances (IAM/OAuth via the S3-synced DB,
  background-job leases) versus instance-local (sessions, multipart uploads,
  metadata cache, rate limiter), plus the hard prerequisites for running behind a
  load balancer. See also `docs/plan/architecture-ha-audit-2026-06-28.md`.

### Fixed

- **Multi-instance config sync no longer clobbers in-flight job state.** The
  encrypted config DB sync replaced the **whole** SQLCipher file on every
  download — wiping this node's per-node coordination state (replication /
  lifecycle / maintenance job cursors and leases, the event outbox, listener
  cursors) along with the IAM tables it was meant to share. The sync now merges
  **only** the IAM tables out of a peer's DB, leaving coordination state intact,
  so background jobs and event-driven replication stay consistent across a synced
  fleet. A schema-version guard skips the merge during a rolling upgrade rather
  than risk a column mismatch, and the sync ETag only advances on a successful
  merge (a failed merge retries on the next poll).
- **`CompleteMultipartUpload` on the wrong instance now explains itself.**
  Multipart upload state is per-instance; behind a non-sticky load balancer a
  part/complete landing on a different node than the create returned a bare
  `NoSuchUpload`. The error message now names the per-instance cause and points
  at sticky sessions (the S3 error code is unchanged for client compatibility).
- **Startup banner no longer disagrees with the runtime on proxy-header trust.**
  The banner parsed `DGP_TRUST_PROXY_HEADERS` as a narrower set than the runtime
  (`yes`/`on` logged "untrusted" while the runtime trusted them); both now use
  the same parser.

### Changed

- **The storage backend's streaming memory bound is now enforced by the type
  system.** `get_passthrough_stream` / `get_passthrough_stream_range` had
  buffering fallbacks that a backend could silently inherit (defeating the
  memory bound for large ranged GETs); they are now required methods. No
  behavior change for the built-in filesystem and S3 backends.
- **Internal hardening + test-determinism:** typed config-apply pipeline shared
  by the backup-restore path, replication run/event version counters that replace
  sleep-based test waits, `parse_copy_range` unit + property tests, and a shared
  `RunLease` type. The Jobs admin tables also render consistently across mobile
  and desktop.

## v1.7.0 — 2026-06-28

### Fixed

- **Batch uploads under one presigned POST signature no longer 403.** A
  presigned browser/CI form-POST policy with `starts-with $key` is designed to
  upload many files under a single signature (e.g. a release's `.zip` +
  `.sha512` + `.sha1`). The replay guard treated the second and later files as a
  replay attack and intermittently returned `403 SignatureDoesNotMatch` — after
  the body had fully uploaded — whenever two files were signed in the same
  second. The guard now keys on the signature **and** the file fingerprint, so a
  batch of distinct files passes while an exact resend stays an idempotent
  overwrite. The policy's own conditions (`starts-with $key`,
  `content-length-range`, `expiration`) remain enforced on every request and are
  the real bound on what a captured signature can write.

### Added

- **Streaming delta compression for unbounded object sizes (opt-in, dormant by
  default).** New code paths reconstruct (GET) and encode (PUT/POST/copy) delta
  objects through bounded-memory spool files instead of buffering the whole
  object in RAM — so delta dedup can scale past the previous in-memory ceiling.
  This is **off by default**: `DGP_SPOOL_THRESHOLD_BYTES` defaults to
  `max_object_size`, so the streaming paths are unreachable until an operator
  lowers the threshold. New tunables: `DGP_SPOOL_DIR`, `DGP_SPOOL_MAX_BYTES`,
  `DGP_SPOOL_THRESHOLD_BYTES`, `DGP_SPOOL_ACQUIRE_TIMEOUT_SECS`,
  `DGP_CODEC_STALL_SECS`, `DGP_CODEC_ABSOLUTE_SECS`. The xdelta3 codec gained a
  stall-based watchdog and streaming entry points; the storage backends gained
  `get_reference_to_file` / `put_reference_from_file` (filesystem hardlinks, S3
  streams). See `docs/plan/streaming-delta-any-size.md`.

## v1.6.0 — 2026-06-27

### Added

- **Instant per-bucket size — no more O(n) listing sweeps.** S3 has no
  protocol call for "how big is this bucket?" — the only primitive is an
  O(n) `ListObjectsV2` sweep, and the old stats scan capped out at 1000
  objects per bucket (slow, and simply wrong for large buckets). The proxy
  now keeps a running per-bucket counter (object count + logical pre-delta
  bytes + stored bytes), updated on every write and delete, the way Ceph or
  Backblaze B2 surface an instant number. `/_/stats` reads it in O(1) — the
  1000-object cap and `truncated` flag are gone — and a **bucket size chip**
  in the browser top bar shows size · object count at a glance (admin
  session only). The counter is per-instance and best-effort (it never
  blocks or fails an S3 request); a **Refresh** button runs an uncapped full
  reconciling scan on demand. `GET /_/api/admin/usage/bucket/:bucket` exposes
  the O(1) read; `POST /_/api/admin/usage/refresh` triggers the reconcile.

- **Save-time config advisories.** The admin Apply dialog (and `config lint`)
  now surface cross-field "this combination is suspicious" warnings *before*
  you save, instead of leaving you to discover the misconfiguration in
  production. Seed rules catch a rate limit running with proxy-header trust
  disabled (which collapses every client onto the proxy's own IP and one
  shared rate-limit bucket), a stale `${username}` IAM permission template
  that silently denies access, a frozen bucket quota, and a public-prefix
  rule that is redundant when auth is already open.

- **In-GUI operational logs — live tail + filter, no SSH required.** A new
  **System logs** view in the admin UI tails the proxy's operational log
  stream live (server-sent events) with a Follow toggle, and filters a
  bounded in-memory backlog by level, target, and free-text search — so
  diagnosing an incident no longer means SSH-ing in to grep stdout. Backed
  by `GET /_/api/admin/logs` (filtered backlog) and
  `GET /_/api/admin/logs/stream` (live SSE), both admin-session-gated. The
  ring is per-instance and in-memory (size via `DGP_LOG_RING_SIZE`, default
  2000; floor via `DGP_LOG_RING_LEVEL`, default INFO) — it supplements, and
  does not replace, shipping the full stdout stream to your log aggregator.

- **`DGP_LOG_FORMAT=json` structured logs.** Opt-in JSON log output so prod
  logs are field-greppable with `jq` (e.g. by client IP, bucket, or action)
  instead of being parsed out of free-text lines.

### Changed

- **Slimmer admin sidebar.** The settings sidebar was consolidated from
  eight groups down to five — single- and two-leaf groups that cost more in
  headers than they earned are folded together (Dashboard, Trace, Delta
  efficiency, Audit log, and System logs now sit under one **Observability**
  group; the single Jobs screen moves under Storage). Every page URL is
  unchanged.

- **More readable audit & auth logs.** Audit lines now resolve the client IP
  the same proxy-aware way the rate limiter does (no more `ip=unknown`
  splitting one client across two values), and brute-force / lockout log
  lines now include the rate-limit bucket key and proxy-trust state — the
  fields that make "all clients collapsed onto one bucket" obvious at a
  glance.

### Fixed

- **Delta uploads work on newer xdelta3 builds (3.1+).** A newer xdelta3
  enables stream "armor" by default, which requires a seekable target the
  proxy doesn't provide when piping — making every delta-eligible `PUT`
  fail with `armor requires a seekable target` on those builds. The codec
  now probes its xdelta3 at startup and disables armor when supported,
  while staying compatible with the older 3.0.x builds that lack the flag.
  Deltas remain format-identical across versions (plain RFC-3284 VCDIFF), so
  a delta encoded on one xdelta3 version still decodes on any other. The
  exact xdelta3 version and armor state are now logged at boot.

## v1.5.4 — 2026-06-27

### Changed

- **Jobs UI polish.** Run/failure tables now show relative times ("3h ago")
  with the full timestamp on hover. The Runs table replaces the
  scanned/copied/skipped/errors number columns with a single proportional
  progress bar (green = copied, red = errors, blank = skipped/already-in-sync;
  the copied count is overlaid, full breakdown on hover) and a clock icon for
  scheduler-triggered runs — freeing horizontal space. Resuming or running a
  rule now immediately refreshes its runs + failures tables so the new run
  shows without reopening the drawer.

### Fixed

- **Clearer "scanned vs processed" reporting.** A run showing `scanned=600,
  processed=0` previously hid the skipped count, making it look stalled when in
  fact all 600 objects were already in sync (nothing to copy). The skipped
  count is now surfaced (in the progress bar + on hover), so an incremental
  run's "nothing to do" outcome is transparent.

## v1.5.3 — 2026-06-26

### Added

- **Delta-passthrough replication fast path.** Replicating a delta-compressed
  object between two compressed buckets no longer reconstructs the full object,
  ships it whole, and re-compresses it at the destination. When the destination
  already holds the byte-identical reference baseline (or has none yet — it's
  seeded), the `.delta` blob is shipped **verbatim**: no xdelta3 on either end,
  and only the delta's bytes cross the wire instead of the full logical object.
  For versioned-artifact mirrors this is a large egress + CPU saving. The fast
  path is gated hard for correctness — it only fires when the destination
  reference's checksum matches and both sides are plaintext, and always falls
  back to the proven reconstruct path otherwise. Each run reports how many
  objects took the fast path and the egress bytes saved (a
  `deltaglider_replication_delta_passthrough_bytes_saved_total` metric).

## v1.5.2 — 2026-06-26

### Fixed

- **Reject malformed `//` keys at ingest.** The proxy is the S3 gateway, but it
  used to store a client's path-join bug verbatim — keys with an empty path
  segment (`a//b`, distinct from `a/b` in S3). Now `PUT`, browser `POST`
  form-upload, and multipart uploads all refuse internal `//` keys. Reads and
  deletes stay permissive so any pre-existing `//` objects remain reachable for
  cleanup; a single trailing `/` (folder marker / listing prefix) is unaffected.

- **Parity Verify survives transient listing throttle.** A parity audit over a
  large bucket lists both sides page-by-page; a single Hetzner `503 SlowDown`
  mid-scan used to fail the whole verify. The page-list now retries transient
  throttle errors with backoff, so a momentary 503 no longer aborts the audit.

- **Live job Runs tab.** A running job's Runs tab now updates its
  scanned/processed counters live, sourced from the jobs-list poll (no second
  poller) — and refetches run history once when the run finishes.

## v1.5.1 — 2026-06-26

### Added

- **Replication parity audit — "is my mirror verified identical?"** A new
  **Verify** tab on each replication job runs an on-demand source↔destination
  parity check and returns an explicit verdict instead of inferring sync from
  `status=succeeded`. It compares logical SHA-256 + size from metadata (no
  downloads — works for delta-stored objects too) and classifies every object
  Match / checksum-mismatch / missing-on-destination / extra-on-destination.
  The green **"Verified in sync"** verdict is the headline; a foreign-object
  three-tier verifier (sha → etag+size → size-only) avoids false alarms on
  objects not written through the proxy.

- **Closed-loop remediation per finding.** Every difference now explains its
  cause, says **policy-awarely** whether re-running the rule will fix it, and
  guides the operator to the right action. Crucially honest: a checksum mismatch
  under a `skip-if-dest-exists` rule is reported as "re-run won't help — overwrite
  manually or change the policy", not a false "just re-run". A persistently
  failing copy surfaces its last error. "Run now" is offered only where it
  actually helps.

### Fixed

- **Replication retries transient source 5xx.** Transient Hetzner-phrased
  throttle/gateway errors (`throttled (status=503)`, `failed (status=502/504)`)
  are now recognised as retryable, so small objects no longer land in the
  failure ring on a momentary source blip — they retry in-line and succeed
  within the same run.

## v1.5.0 — 2026-06-25

### Added

- **Gigantic-file replication: streaming multipart copy with rclone-class
  concurrency.** Replicating a large passthrough object (e.g. a 30 GB backup
  tarball) used to buffer the whole object in memory twice and fail when the
  single monolithic GET dropped mid-stream. The transfer path now streams large
  passthrough objects source→destination via multipart upload with **bounded
  memory** (only `upload_concurrency × part_size` resident, not the whole
  object), **per-part range-resume** (a dropped connection retries just that
  part, not the entire object), and **concurrency** on two axes — parts within
  an object and objects within a run:

  ```yaml
  replication:
    transfers: 4            # objects copied concurrently per run
    upload_concurrency: 4   # multipart parts in flight per object
  ```

  Delta objects still reconstruct transparently; proxy-side AES-encrypted
  backends fall back to the buffered path (native multipart for them is
  deferred). New `max_passthrough_object_size` (default 64 GiB) decouples the
  streaming ceiling from the delta-reconstruction limit.

- **Replication run resilience.** A single slow or poison object can no longer
  kill a whole run. Lease defaults raised (TTL 60s→300s, heartbeat 20s→60s) so a
  multi-minute copy can't lapse the run lease; new `replication.object_timeout`
  (default `30m`) bounds a stalled copy; `replication.object_skip_after_failures`
  (default 5) skips an object that fails N consecutive runs so it stops blocking
  the queue head (stays visible in the job's failures).

- **Replication observability.** New Prometheus metrics expose the streaming
  characteristics for Grafana: `deltaglider_replication_part_bytes_resident`
  (+`_peak`), `_parts_inflight` (+`_peak`), `_objects_inflight` (+`_peak`),
  `_multipart_parts_total`, `_part_retries_total`, `_bytes_streamed_total`.

## v1.4.3 — 2026-06-18

### Added

- **Count-based lifecycle retention (`retain-newest`).** A new lifecycle
  action that keeps the newest N objects in a prefix and deletes the rest
  — selection by *count*, not age — for the canonical "keep the last N
  backups" cleanup that native S3 lifecycle never shipped:

  ```yaml
  action:
    type: retain-newest
    count: 2
    qualify:                   # eligibility filter (NOT a delete guard)
      min_size_bytes: 1048576  #   ignore truncated/empty junk
      min_age: "1h"            #   ignore in-flight uploads
    protect_younger_than: "7d" # optional delete-side guard
  ```

  `qualify` is an eligibility gate — an object failing it is invisible
  (never counted toward N, never deleted) — so an accidental empty or
  half-written file can't anchor the keep set or displace a real backup.
  `protect_younger_than` is a separate delete-side guard (spares an object
  this run, never promotes it into the keep set). "Keep newest N" is
  set-relative, so it runs on a dedicated collect→rank→act worker path;
  the age-based path stays per-object/streaming and unchanged.

- **Savings dashboard reads as a before/after bill.** The metrics hero
  dollar line now tells the bill story directly: the regular monthly bill
  (what you'd pay without DeltaGlider) struck through, the compressed bill
  as the green headline (what you actually pay), and the saving kept quiet
  underneath ($/mo · $/yr). Previously the green headline showed the
  *saved* amount, which read like "what you pay" when it was the opposite.

### Fixed

- **Browser form-POST upload returned 403 on an idempotent retry.** The
  presigned form-POST replay cache was keyed only on the SigV4 signature
  and rejected *any* second request bearing an already-seen signature for
  up to 24h (the policy-expiry-capped TTL). A presigned POST's signature
  is deterministic for a given policy + second-resolution `x-amz-date`, so
  a CI retry or pipeline re-run of the same artifact re-sent the identical
  signed request and got a spurious `403 SignatureDoesNotMatch` (observed
  uploading the deterministic `.sha1` / `.sha512` siblings right after a
  `.zip`). The replay entry now also fingerprints the `(key, body)` the
  signature first wrote: re-sending the **same object** is an idempotent
  retry and is allowed, while reusing a captured signature to write a
  **different key or body** is still blocked (form-POST `key` is
  `starts-with ""`, so one signature could otherwise authorise writing
  anywhere). Replay protection is preserved; legitimate retries succeed.

### Docs & site

- **Documentation site overhaul.** A Warp-style collapsible sidebar tree
  with a calmer editorial type scale and focus-on-current-section
  navigation; clickable heading anchors; a readable search input with a
  correctly-centred Clear button that closes on result selection; the
  `/docs` landing reworked into 3-up feature cards with readable
  descriptors; and an accessibility/readability pass (type scale, code
  panels, link accent, inline-code chip sizing).
- **Accurate, more complete docs content.** Acted on an expert docs-site
  review (search, intro, S3-compatibility, FAQ) and onboarding/
  architecture/versioning gaps; corrected the `authentication: none`
  tutorial; embedded all product-doc screenshots (not a stale subset);
  and replaced the ASCII data-path diagram with a rendered image.
- **Marketing site polish.** Split-bleed hero with an upbeat captioned
  demo video, a lighter page background, and a branded glow on the demo
  video frame.

## v1.4.2 — 2026-06-13

### Added

- **Inline video & audio preview in the object browser.** Double-clicking
  (or the inspector Preview button on) an `mp4` / `webm` / `mov` / `m4v` /
  `ogv` object now plays it in a native `<video>` player, and `mp3` / `wav`
  / `ogg` / `m4a` / `aac` / `flac` / `opus` in an `<audio>` player —
  streamed from a presigned URL so the proxy's range support (`206 Partial
  Content`) handles seeking without buffering through the browser tab. A
  codec the browser can't decode falls back to the existing Download
  affordance. Previously these fell through to "Preview not available".

## v1.4.1 — 2026-06-12

### Removed (breaking)

- **TOML config support removed entirely.** YAML is the only config
  format. Gone: TOML loading (`Config::from_toml_file` / `from_toml_str`
  and the `.toml` boot path), TOML persisting, the `config migrate`
  subcommand, the `--show-toml` flag, the
  `deltaglider_proxy.toml.example` file, and the
  `DGP_SILENCE_TOML_DEPRECATION` env var. A `.toml` config — pointed at
  via `DGP_CONFIG`/`--config` or found on the default search path — now
  fails startup loudly with: "TOML configs are no longer supported
  (removed in v1.4.1). Convert with `deltaglider_proxy config migrate`
  on v1.4.0, then point the server at the YAML file." Upgrade path:
  run `config migrate` on v1.4.0 (the last release that ships it)
  BEFORE upgrading.

### Added

- **`${env:NAME}` references round-trip.** The proxy now records which
  config values were resolved from `${env:...}` references and re-emits
  the references — instead of materialized secrets — when persisting the
  config to disk (GUI changes) and in `GET /config/export`. Redactors
  keep references intact (a reference is not a secret). The admin
  `/config/apply` document path now also expands `${env:NAME}` against
  the server environment. Together these make the IaC loop lossless:
  provision a secret-free template, tweak via the GUI, export, and
  commit the export straight back into IaC.

### Fixed

- **Apply dialog showed "No changes detected" for credential
  rotations.** The section diff redacted secrets on both sides before
  comparing, so rotating a secret access key, encryption key, OAuth
  client secret, or webhook header produced an empty diff. Secrets are
  now projected to deterministic one-way fingerprints (`fp:xxxxxxxx`)
  for the comparison: unchanged secrets compare equal, rotations
  surface as a readable fingerprint swap, and no key material appears
  in the dialog. `${env:NAME}` references stay readable verbatim.

## v1.4.0 — 2026-06-12

### Added

- **One Jobs surface.** Replication rules, lifecycle rules, and one-off
  maintenance jobs (bucket migration, re-encryption) now live on a single
  admin screen backed by a unified API (`GET /jobs`, per-kind
  pause / resume / run-now / preview / cancel, `POST /jobs/reencrypt`,
  `POST /buckets/:bucket/migrate`). The old per-subsystem
  `/replication*`, `/lifecycle*`, `/maintenance*` admin routes are gone.
- **Bucket migration between backends** as a resumable background job
  (stage → copy → verify → flip → cleanup) with a per-bucket write gate:
  writes to a bucket under maintenance get `503 Slow Down`, reads pass.
  Re-encrypt jobs use the same machinery, survive restarts, and never
  resurrect a peer instance's live job after an IAM-DB sync.
- **Redesigned Analytics dashboard.** Percent-led savings hero
  ("270% smaller") with a before/after proof bar, one unified bucket list
  (ratio + footprint per bucket, per-row scan), an "est. $ left on the
  table" panel for compression-off buckets, a scan-coverage strip, and a
  designed empty state. The old gauge / facts-grid / duplicate top-buckets
  panels are gone.
- **App-wide keyboard shortcuts**: ⌘K command palette over the whole admin
  IA, ⌘S apply-current-section, `?` shortcuts help, arrow-key navigation
  in the object browser.
- **Multi-backend bucket management**: create-a-bucket-on-a-named-backend
  admin API + UI, backend origin badges across the browser and admin.
- **Documentation rewritten to Diátaxis** — 3 executed tutorials, 25
  goal-named how-to guides, 13 reference pages, 5 explanations; 14 new
  product screenshots; the marketing site renders the same corpus.
- **Prod-config regression tests**: a sanitized structure-true snapshot of
  the production config validated in the CI gate (parse, declarative-IAM
  reconciler validation, export round-trip) plus a local harness
  (`scripts/test-prod-config.sh`) that boots the current branch against
  the real prod backup with dynamically derived assertions.

### Fixed

- Creating a bucket on a non-default backend could land it on the wrong
  backend on case-mismatched names.
- Lifecycle crash-resume could replay a stale cursor after a same-named
  rule was redefined with a different scope (cursor is now scope-stamped).
- Maintenance requeue-on-boot is lease-aware — a synced config DB carrying
  a peer's live job is no longer resurrected locally.
- Phase machines (migrate / re-encrypt) now fail loudly when a pagination
  page budget truncates a phase instead of silently advancing.
- Admin bulk copy/move/delete now participates in the per-bucket write
  gate instead of bypassing it.
- Jobs table no longer renders job names one character per line in narrow
  columns.

## v1.3.1 — 2026-06-05

## v1.3.0 — 2026-06-05

### Changed (breaking) — IAM permission templates are now `${iam:...}`

- IAM identity templates in `resources` / string condition values are now
  **`${iam:username}` and `${iam:access_key_id}`** (previously bare `${username}`
  / `${access_key_id}`). The `iam:` prefix makes them an explicit namespace,
  symmetric with the new `${env:NAME}` config expansion — every `${ns:name}`
  declares when it resolves (iam = request time, env = load time), and a bare
  `${...}` is now a literal.
- **Breaking:** a bare `${username}` no longer substitutes — it fails policy
  validation (user/group API + declarative apply). Update existing policies to
  the `${iam:...}` form. No back-compat shim.

### Added — in-process `${env:...}` config expansion

- **Config files now expand `${env:NAME}` / `${env:NAME:-default}` against the
  environment when loaded**, removing the need for an external `envsubst` step in
  deployments. Ship a secret-free config with `${env:...}` placeholders and inject
  the values as env vars; an unset reference (with no default) fails loudly at
  load instead of silently leaving a hole.
  - The `env:` prefix is mandatory: it keeps env placeholders distinct from DGP's
    runtime IAM permission templates (`${username}`, `${access_key_id}`,
    `${email}`, `${filename}`), which are left untouched for the auth layer.
  - `$$` is a literal `$` escape (e.g. for a literal `${...}` in a comment).
  - Applies on the disk-load paths — server startup, `config lint`, and
    `config apply` — but NOT `config migrate` (templates are preserved) nor the
    admin API's in-memory doc-apply (no surprise expansion against the server env).

### Added — Slack notifications connector

- **Object events can now post to Slack.** Setting `event_delivery.format = slack`
  renders each outbox event as a Slack message (Block Kit + plain-text fallback)
  instead of the raw `{schema,event}` JSON envelope. Two delivery modes:
  - **Incoming Webhook URL** — point `webhook_url`/`webhook_urls` at a
    `hooks.slack.com` URL. Each URL is bound by Slack to a single channel; the
    cosmetic `slack_username` / `slack_icon_emoji` overrides apply here.
  - **Bot token** (`slack_bot_token`, `xoxb-…`) — delivery uses the Slack Web API
    (`chat.postMessage`), posting to `slack_channel` with support for `@`-mentions
    and any channel via `chat:write.public`.
- **Per-bucket / per-prefix channel routing** (bot-token mode only). When
  `slack_routes` is non-empty, an eligible event posts to EVERY route it matches —
  so different buckets/prefixes can fan out to different channels (and one object
  can hit several). `slack_notify_kinds` (default `["ObjectCreated"]`) plus
  `slack_include_globs` / `slack_exclude_globs` are a global pre-filter for what's
  eligible; routes then pick the channels.
- **Editable from the admin UI** at Configuration → Advanced → Webhook delivery,
  alongside the raw-webhook config. The **bot token is a secret**: it's masked in
  the GUI and in every export, and leaving the masked value untouched preserves
  the real token on save (both the section-PUT and full-document export→apply
  paths), exactly like webhook auth headers.

## v1.2.0 — 2026-06-02

### Added — event-driven replication

- **Replication now reacts to object mutations in near-real time.** Previously
  replication was pure-poll: a timer did a full `list + HEAD` diff every tick,
  scaling with bucket size rather than change rate. Object mutations
  (PUT / DELETE / COPY / CompleteMultipartUpload) are now appended to the durable
  `event_outbox` and drained by a per-process consumer that fans each key out to
  the matching replication rules. The per-rule `interval` is repurposed as a slow
  (default **24h**) full-reconcile safety net — events are the primary trigger.
  - Pub/sub via a per-listener cursor over the append-only outbox: webhook
    delivery and replication keep independent cursors and never contend.
  - Per-key compaction collapses a burst of events for one key into a single
    liveness verdict; idempotency stays in one place (the planner + a dest HEAD),
    shared with reconcile — no new per-key sync table.
  - At-least-once delivery: the cursor advances only to the highest contiguous
    fully-handled event id; reconcile backstops the rest.
  - The webhook pruner clamps its delete floor to the smallest **active** listener
    cursor, so a stuck or disabled consumer can no longer pin the outbox and let
    it grow without bound.

### Added — Webhook delivery GUI

- **Webhook (event-delivery) config is now editable from the admin UI** at
  Configuration → Advanced → Webhook delivery — the last config surface that was
  YAML/env-only. Enable switch, endpoint list, auth-header editor, retry /
  retention / batching tuning, and a live delivery-status strip linking to the
  Event Outbox viewer.
- **Header secrets are masked and preserved.** Header values are shown masked in
  the GUI and in every export; leaving a masked value untouched preserves the
  real token on save (both the section-PUT and the full-document export→apply
  paths), while a removed header is deleted and a renamed-but-not-retyped secret
  is blocked rather than silently dropped.

### Fixed — CI

- **Self-hosted runner "Too many open files".** The CI integration job runs ~35
  test binaries in parallel inside Ryzen LXC runners whose nested dockerd
  defaulted to a 1024 nofile limit; the aggregate fd count overflowed it. Raised
  the limit at the dockerd, workflow (`--ulimit`), and test-harness (seed
  concurrency cap) layers.

## v1.1.2 — 2026-06-02

### Fixed — hardening (from an adversarial Rust audit)

- **Form-POST uploads can no longer OOM the proxy.** The `multipart/form-data`
  POST interceptor buffered the request body with no ceiling
  (`to_bytes(usize::MAX)`); because it ran above `DefaultBodyLimit` — which only
  does an eager `Content-Length` check — a chunked or oversized POST slipped past
  the limit. Now bounded by `max_object_size` (oversized → `413`). This also
  fixes a real upload failure with aws-cli's chunked transfer encoding.
- **CopyObject on a concurrently-deleted source now returns `404`, not `500`.**
  The generic S3 error classifier didn't recognise `NoSuchKey`, so a benign race
  surfaced as an internal error.
- **Form-POST signature length is no longer leaked via timing.** The HMAC compare
  now rejects any signature that isn't exactly 64 hex characters before any
  length-dependent work.

## v1.1.1 — 2026-06-01

### Changed — IAM permission editor

- **One-line grant editor.** Each permission rule is now a single row —
  `WHERE` (bucket / prefix) + `CAN DO` (the five atomic actions as a horizontal
  strip of on/off toggle-chips) + Conditions + Remove. The chips are an
  independent multi-select with a checkbox indicator (solid when on, dashed when
  off), so "write without delete" is expressible; the Admin chip auto-disables
  on prefix-scoped grants (a bucket-level op is meaningless on a sub-prefix), and
  a live plain-language caption summarises each grant. "Clear all" appears inline
  beside the actions when more than one is selected.

### Fixed — IAM permission editor correctness

- **Resource rows no longer drop or re-key on blur.** The on-blur normalizer
  re-split the whole comma-joined resource string, discarding in-progress empty
  rows and reassigning React keys to surviving rows; it now normalizes only the
  blurred row in place.
- **Narrowing a grant's scope no longer silently loses the rule.** Reducing a
  resource from a bucket to a sub-prefix strips the now-invalid `admin` action,
  and any incomplete rule (missing actions or resource) is flagged inline ("…or
  this rule is dropped on save") instead of vanishing on Apply.
- **Invalid resource patterns are caught inline.** Patterns the server rejects
  (a `*` that isn't trailing, embedded whitespace) now show an inline error
  before Apply, instead of an opaque HTTP 400.

## v1.1.0 — 2026-05-31

### Added

- **Full IAM export/import as YAML.** The admin GUI Account menu gains
  "Export full IAM (YAML)" and "Import full IAM (YAML)", round-tripping the
  entire IAM state (users, groups, OAuth/auth providers, group-mapping rules)
  as declarative `access:`-shaped YAML — distinct from the runtime-config YAML,
  which excludes the encrypted IAM DB. Export includes real secrets for a
  lossless round-trip (with a prominent live-credentials warning); import is a
  dry-run change preview → confirm → atomic single-transaction reconcile.
  Backed by new admin endpoints `config/declarative-iam-{export,validate,apply}`
  (mode-agnostic, admin-GUI-session gated).

### Fixed — IAM permission editor (GUI)

- **Bucket-root listing ("" prefix) is now expressible.** The `s3:prefix`
  condition editor round-tripped through a comma-joined string that silently
  dropped the empty-string entry, so "list from the bucket root" could not be
  saved. The editor now uses a string-array contract end-to-end with a
  dedicated "List bucket root (empty prefix)" toggle; the empty string is
  preserved through save and reload.
- **Prefix conditions no longer auto-append a trailing slash on blur.** For an
  `s3:prefix StringLike` condition, `ror/libs` and `ror/libs/` are not
  equivalent (the slash-less form also matches `ror/libs-internal/…`); the blur
  normalizer now preserves the operator's trailing-slash choice.
- **Resource rows keyed by stable ids** (were array-indexed), removing a
  stale-key class of focus/row-confusion bugs when adding or deleting rows.
- **Inline unknown-bucket warning.** A resource pattern targeting a bucket that
  doesn't exist (e.g. `ror/lib/*` when the data is in `beshu/ror/libs/*`)
  silently grants nothing; the rule editor now flags it inline with a
  near-miss suggestion.

### Changed — bucket browser & dashboard

- **URL-routed bucket browser.** Browser navigation (bucket, folder prefix) is
  reflected in the URL, so back/forward, deep-links, and reload now restore the
  exact view instead of resetting to the root.
- **Dashboard scan state survives navigation.** "Scan all buckets" results are
  server-side state the dashboard re-attaches to on mount (including in-flight
  scans), and cached results carry a derived staleness nudge after 6 hours
  rather than silently disappearing when you navigate away and back.

## v1.0.1 — 2026-05-31 — Hardening, cleanup & reliability

A large quality release: the admin UI was hardened against a class of
state-management bugs and then substantially refactored for less code and
cleaner structure; the S3 bucket browser got the same treatment; and several
correctness/reliability gaps were closed across the engine and S3 layer. No
wire-format or breaking changes — drop-in over v1.0.0.

### Fixed — data integrity & correctness

- **Same-location move no longer deletes data.** The server bulk-move handler
  did copy-then-delete-source for every item; a "move" whose destination
  resolved to the same bucket+key as the source was a self-copy no-op, so the
  unconditional source delete destroyed the only copy. A server-side guard
  (`is_same_location_move`) now skips the source delete for any such item,
  regardless of what the client sends.
- **Range-GET out-of-bounds panic** on objects whose stored `file_size`
  metadata exceeded the reconstructed byte length now returns `400 InvalidRange`
  instead of crashing the worker.
- **Doubled-quote ETag** on passthrough HEAD/GET (`""abc""`) fixed to a single
  quoted form; strict S3 clients rejected the doubled form.
- **Admin config editors**: eliminated a class of row-drop / stale-closure /
  lost-edit / index-key bugs (prefix list, permissions, buckets, advanced,
  credentials, auth-rules, setup wizard); a failed Apply no longer discards
  in-flight edits.
- **Bucket browser**: inspector async-race (download/share landing in the wrong
  object), pagination desync on search, bulk-copy not clearing selection,
  destination-prefix join bug, 0-byte upload handling, and a perpetual
  "Loading compression stats…" spinner for passthrough objects.

### Changed — performance & logging

- **LIST `metadata=true` skips the per-object HEAD for passthrough, non-delta
  files** (checksum sidecars, images, …): they're stored verbatim so the LIST
  size is authoritative. Cuts the upstream HEAD burst on build-artifact
  listings (which was also a throttle/500 trigger).
- **Tamed the `PATHOLOGICAL` log flood**: missing DG metadata on a normal
  passthrough file is benign and now logs at DEBUG; the loud WARN is reserved
  for `.delta`/`reference.bin` files where it actually breaks reconstruction.
- **Catch-all 500s now log the upstream cause** before mapping, so production
  500s are debuggable.

### Changed — admin & browser UI refactor (no behavior change)

- Admin UI clean-code + architecture pass: migrated Buckets/Lifecycle/
  Replication onto the shared `useSectionEditor`; extracted `MasterDetailPanel`,
  `RuleListEditor`, and a shared overlay-dropdown primitive; split the four
  largest panels into per-concern files; split `adminApi.ts` into a barrel over
  domain modules; ~1k LOC of duplication removed.
- Bucket-browser clean-code + correctness pass: shared `getFileName` /
  `downloadBlobAsFile` / `pluralize` helpers, `StorageTypeTag` / `FolderSizeCell`
  extraction, s3client pure helpers.

### Added — testing

- Codec encode→reconstruct **round-trip property test** (the core data-integrity
  invariant), a **criterion benchmark harness** for the codec hot paths, and a
  panic-surface audit of the request hot paths. Plus ~15 new Node regression
  scripts covering the extracted pure UI helpers.

## v1.0.0 — 2026-05-22 — Project-shape milestone

v1.0.0 marks the official **single canonical implementation**: one Rust
binary (`deltaglider_proxy`) ships the S3-compatible proxy, the
AWS-CLI-shaped `s3` command group, and the web UI. The Python
[`deltaglider`](https://github.com/beshu-tech/deltaglider) tool is
deprecated as of its parallel v6.2.0 release; PyPI installs continue
to work indefinitely but no further updates will land there. The wire
format remains byte-identical across both tools.

This release also closes the four post-v0.12.0 regression fixes
(`HeadBucket` 501, multipart `x-amz-storage-type` header drop, `s3 ls`
doctest, all from the v0.12.0 axum-handler retirement) plus the
small UX gaps the v1.0.0 plan flagged.

### Changed

- **`s3 migrate` learned `--source-endpoint-url`** for cross-provider
  migrations (e.g. Hetzner → AWS). When unset, behaviour is identical
  to v0.12.0: a single engine handles both sides. When set, builds
  two engines (source + destination); credentials are shared across
  both. Per-side credential flags can land later if operators ask.
- **`s3 cp` / `s3 sync` / `s3 migrate` learned `--max-object-size-mb`**
  to override the engine's per-invocation 100 MiB defensive ceiling
  (memory-safe limit for xdelta3 — reference + delta + result all
  held in RAM simultaneously). Operators uploading large artifacts
  (release ZIPs, disk images) used to hit a "Object too large" error
  with no actionable hint; now there's a flag and the error text
  points at it.

### Fixed

- **s3s: implement `HeadBucket` (`HEAD /<bucket>`).** The v0.12.0
  axum-handler retirement deleted the legacy handler but the s3s
  trait impl never had one of its own — s3s's default returned 501.
  Real AWS / MinIO return `404 NoSuchBucket` when the bucket is
  missing; we now mirror that. Restores
  `error_test::test_nosuchbucket_xml_response` and
  `test_entitytoolarge_response`.
- **s3s multipart: emit `x-amz-storage-type` on
  CompleteMultipartUpload.** The legacy axum handler set this header
  from `store_result.metadata.storage_info.label()`; the s3s impl
  dropped it during the v0.12.0 retirement. Restored to match
  `head_object` / `get_object` / `put_object` parity, fixing
  `test_multipart_delta_compression` and
  `test_multipart_large_zip_forces_passthrough_on_s3_backend`.
- **cli docs: `s3 ls` shell example no longer breaks `cargo test --doc`.**
  The four-space indentation made rustdoc try to compile the example
  as Rust. Wrapped in ```text so it stays prose.
- **Stronger `--max-object-size-mb` error path:** Detect
  `EngineError::TooLarge` in `cp` / `sync` / `migrate` and render an
  actionable message naming both the per-invocation flag and the
  server-side `max_object_size` YAML knob.

### Deprecated (downstream — not in this repo)

- **The Python `deltaglider` package is deprecated as of v6.2.0.**
  Migration: `brew install beshu-tech/tap/deltaglider_proxy` (or
  download the binary), then `alias dg='deltaglider_proxy s3'`. Every
  Python subcommand has a 1:1 Rust equivalent. The Python repo will
  be archived approximately one week after v6.2.0 hits PyPI.

## v0.12.0 — 2026-05-19

### Removed (BREAKING)

- **Legacy axum-handler S3 adapter retired.** The `s3s` crate adapter
  has been the production S3 protocol path for several releases; the
  hand-rolled axum-handler implementation it was meant to replace is
  now deleted (~3500 LOC of `src/api/handlers/{object,bucket,multipart}.rs`
  plus the supporting XML response builders, the parity test suite,
  and `src/api/xml.rs`). With it goes:
    * the `s3s-adapter` Cargo feature flag (now an unconditional dep),
    * the `DGP_S3_ADAPTER` env var (no more selector),
    * the `test-s3s-adapter` CI job and the nightly `test-all-s3s-adapter`
      job (every test they ran is in the regular matrix already),
    * the `x-deltaglider-s3-adapter: s3s` diagnostic response header
      (only useful when both adapters coexisted),
    * `docs/dev/s3-adapter-decision.md` and `docs/plan/s3s-adapter-migration.md`
      (superseded by this release).
  Operators previously rolling back via `DGP_S3_ADAPTER=axum` have no
  fallback path. If a behavior regression turns up, file a bug against
  the s3s adapter directly — there is no longer a second implementation
  to fall back on.

### Changed (BREAKING)

- **CLI client verbs moved under `s3` subgroup.** The 10 AWS-CLI-shaped
  client commands (`cp`, `ls`, `rm`, `sync`, `migrate`, `stats`, `verify`,
  `purge`, `get-bucket-acl`, `put-bucket-acl`) are now nested under
  `deltaglider_proxy s3 <verb>` instead of being top-level. Top-level
  `deltaglider_proxy --help` is now uncluttered, listing only `config`,
  `admission`, and `s3` as subcommand groups; future top-level proxy
  flags (`init`, `set-bootstrap-password`, etc.) no longer collide.
  Migration: replace `deltaglider_proxy cp ...` with `deltaglider_proxy
  s3 cp ...` (likewise for the other nine verbs). Operators preferring
  the Python-style invocation can alias `dg='deltaglider_proxy s3'`.
  Library callers (`deltaglider_proxy::cli::cp::run` etc.) are
  unchanged — only the CLI surface moved.

### Fixed

- **Eliminated `unsafe { std::env::set_var("DGP_BACKEND_ALLOW_LOCAL", ...) }`
  from CLI startup paths.** The SSRF allow-local opt-in now flows
  through the typed `BackendConfig::S3.allow_local` field instead of
  via process-env mutation. The legacy `DGP_BACKEND_ALLOW_LOCAL` env
  var is still honoured (backward-compat for existing deployments and
  the proxy's env-driven config layer), so no operator action is
  required. Eliminates a Rust-2024-`unsafe` block from three CLI
  modules (`engine_factory.rs`, `bucket_acl.rs`, `purge.rs`) and makes
  the engine constructible without mutating process state. New
  `BackendConfig::S3.allow_local` (defaults to `false`, serde-skipped
  when unset for clean YAML diffs) is the preferred path going
  forward; legacy YAMLs parse unchanged. Added regression test
  `build_client_allows_dev_local_when_config_field_set` pinning the
  typed-field path independent of env.

- **CI workflow `DGP_BACKEND_ALLOW_LOCAL=true` job-level env**
  ([2fbcc5c](#) + [577edd7](#) + [e643ba3](#)) — wave-1 security
  (`3ff9edc`) rejected `http://localhost:9000` MinIO endpoints by
  default, breaking the `[ci-integration]`-gated Integration Tests
  batch (hidden on main pushes by the gate). Set the opt-in at job
  level in `ci.yml` and `test-all-nightly.yml`; threaded through
  `interop_test.rs`'s `env_clear()` barrier; updated 4 cli_s3 test
  fixtures that forgot to create the source bucket before seeding.
- **`DGP_REPLAY_WINDOW_SECS=0` in CI** ([577edd7](#)) to disable the
  wave-3 SigV4 replay cache for tests that legitimately re-issue
  identical signed requests inside the 2s window. Production keeps
  the cache on; the two auth tests validating the wave-3 replay
  contract override the env back to `2` via `TestServerBuilder::env`.
- **`DGP_USAGE_CACHE_TTL_SECS` made env-configurable** ([2c5ea89](#))
  so quota tests can shorten the 5-minute scan-cache TTL. Production
  default unchanged. Fixed two deterministic-race test failures in
  `quota_test.rs` where the spawned scan finished BEFORE the seed PUT
  body landed on disk, caching a "0 bytes" stale read for 5 minutes.
- **CI builder image now ships `clang` + `lld`** ([95cdeac](#)) —
  the compile-time-optimization PR added `linker = "clang"` +
  `-fuse-ld=lld` to `.cargo/config.toml` but the GHCR builder image
  only had `gcc`. Cascaded every build-gated job into `error: linker
  'clang' not found`. Two-line `apt-get install` addition plus
  verification step (`clang --version`, `ld.lld --version`).

## v0.11.0 — 2026-05-16

### Added

- **Bucket-wide scan endpoint with persistent on-disk cache**, backing
  the dashboard's headline totals. Replaces the old `/_/stats` path
  that capped at 1,000 objects per scan — useless on any real bucket
  (a 1.4 TB Hetzner bucket with 79k objects reported "1,000+" and
  guessed savings off the first kilobyte). New
  `GET /_/api/admin/diagnostics/scan/status[?bucket=X]` returns the
  cached map (or single bucket); `POST …/scan/start` kicks a
  paginated walk; `POST …/scan/stop` cancels; `DELETE …/scan` forgets
  a cached result; `GET …/scan/stream?bucket=X` opens an SSE feed of
  per-page progress (`objects`, `original_bytes`, `stored_bytes`,
  `pages_done`, `has_more`). Results persist to
  `.deltaglider_scans/<bucket>.json` with a schema-version field —
  results survive proxy restart, no TTL, regenerate on deserialise
  failure. Per-bucket scan handle backed by `tokio::sync::watch` +
  `CancellationToken`; the scan continues to completion even after
  every SSE subscriber disconnects (useful for long PB-scale walks
  left running overnight). 6 unit tests cover persistence, corrupted-
  file recovery, version-mismatch rejection, and bucket-name
  sanitisation against `..` / `/` traversal.

- **"Money shot" Analytics dashboard redesign.** The four flat KPI
  cards (Total storage · Space saved · Savings % · Est. monthly
  savings) collapse into one 12-col `HeroSavingsPanel` showing
  storage saved at billboard scale with a count-up animation on
  first visit per session (`sessionStorage` gate, honours
  `prefers-reduced-motion`), a scale-accurate kept-vs-saved bar
  echoing the hero ratio, a dollar savings line with cost-rate
  preset popover, and a cache-age footer line ("Newest scan 47 s
  ago · Oldest 3 h 12 m ago · 2 buckets excluded"). Single new
  dependency: `motion@^12` for the orchestrated count-up + bar-grow
  animation (~5 KB initial, ~30 KB lazy). Below the hero, the old
  "Storage by bucket" recharts stacked bar — which collapsed to a
  single line when one bucket dwarfed the rest — is replaced by a
  **Bucket fleet** view where every bucket gets a full-width ratio
  bar plus a thin scale-relative footprint bar underneath, so even
  tiny buckets are legible. The dead "Scan progress" + "Compression
  opportunities" panels (empty 90% of the time) become a **By the
  numbers** insights grid (largest bucket / biggest single saving /
  best & worst ratio / total objects / avg ratio) and a
  **Compression effectiveness** radial gauge with explicit
  tier-breakdown (Excellent ≥ 50 %, Good 20–49 %, Low < 20 %, None
  0 %, N/A < 2 objects). The gauge value is *bytes-weighted* — a
  1.4 TB bucket at 93 % dominates a 88 KB bucket at 0 % — so the
  number matches the operator's intuition of "what's my storage
  bill doing", not the naive unweighted mean that penalises trivial
  buckets. Per-bucket Scan / Re-scan / Stop affordances surface
  directly in the Top buckets table; a backend chip identifies
  which named backend each bucket lives on; the table is
  sortable by original size / bytes saved / ratio / object count /
  most recent scan, with the operator's choice persisted to
  `localStorage`.

- **Delta-efficiency per-prefix "verify" deep dive.** New
  `POST /_/api/admin/diagnostics/delta-efficiency/verify` does the
  HEAD-based scan path (vs the cheap lite scan that powers the
  bucket-wide overview) for a single prefix the operator opted into,
  returning true per-file savings + a sorted `per_delta` array
  suitable for percentile / distribution rendering. Cost: one
  prefix-scoped LIST + one HEAD per delta, bounded-parallel via the
  backend's `bounded_head_calls`. Frontend exposes this as a "Verify
  savings" row affordance in `DeltaEfficiencyPanel` — the lite scan
  remains the default so the bucket overview stays fast, and the
  verify path is only run when the operator wants the exact numbers
  for one prefix. 5 unit tests pin the response shape and the
  sorting invariant.

### Changed

- **Monitoring-tab refresh controls hidden on Analytics.** The
  cadence selector (`Off / 5s / 30s`), time-range buttons
  (`5m / 15m / 1h`), manual-refresh icon, and "live" pulse dot were
  Monitoring-only chrome but rendered on every tab. They suggested
  Analytics also polled on a cadence — it doesn't, it backs onto
  the persistent disk-cached scan engine. `DashboardToolbar` now
  gates that row on `view === 'monitoring'`.

### Added

- **Delta efficiency diagnostics panel** at
  `/_/admin/diagnostics/delta-efficiency`. Scans every deltaspace in
  the chosen bucket and surfaces prefixes whose reference baseline
  is producing too-large deltas — the v0.9.17 incident shape where
  `s3://beshu/ror/builds/1.70.0-pre5/` had 22 GB of effectively-
  uncompressed deltas because the first uploaded file (a Kibana ZIP
  in store-mode) became the reference for 30+ unrelated ES plugins
  (deflate-mode). Per-prefix verdicts: **Excellent** (median delta
  ≤ 200 KB AND ≤ 5 % of reference), **Good** (median ≤ 1 MB OR ≤ 20
  % of reference), **Fair** (20–50 %; structurally bounded by
  multi-variant prefix mixing), **Poor** (≥ 50 %; wrong reference,
  re-upload), **NoReference** (deltas exist but baseline is missing
  — anomalous). Read-only surface; classifications are advisory and
  the operator decides what to re-upload. Pure-function core
  (`classify_deltaspace`) with truth-table unit tests covering each
  prod scenario from the audit; serde-stable JSON contract pinned by
  test. Background scan + cache + dedup mirroring `UsageScanner`:
  GET `/_/api/admin/diagnostics/delta-efficiency` returns 200 from a
  fresh 5-min cache or 202 + enqueued background scan (with
  panic-safe RAII dedup-key cleanup). POST `…/scan` forces a
  re-scan. The frontend panel polls every 2 s on 202 and shows a
  "cached" tag when the result came from cache so the operator can
  tell stale from fresh.

### Documented

- **Reverse-proxy read-timeout requirement** for large uploads.
  Symptom: large objects (>~50 MB) fail with `502 Bad Gateway`
  surfacing as "Upload failed" in the embedded UI. Root cause:
  Traefik 3.x defaults `respondingTimeouts.readTimeout` to **60 s**,
  killing the body-read mid-upload. The DeltaGlider Proxy itself
  then logs a `400 BadRequest` because hyper's body channel is
  closed beneath axum's `Bytes` extractor (`BytesRejection::
  FailedToBufferBody::UnknownBodyError`, statically defined as
  `#[status = BAD_REQUEST]` in axum-core). Reproduced locally:
  default Traefik 3.6 in front of the proxy → 80 MB at 1 MB/s →
  Traefik returns `504 Gateway Timeout` at exactly 60.7 s. Fix:
  set `entryPoints.<name>.transport.respondingTimeouts.readTimeout`
  to `30m` (or `0` for no limit). For Coolify users: edit
  `/data/coolify/proxy/docker-compose.yml`, add the corresponding
  CLI flag to the `traefik` service `command:` block, restart with
  `docker compose -f /data/coolify/proxy/docker-compose.yml up -d`.
  Cross-reverse-proxy reference table now in
  `docs/product/20-production-deployment.md` (Traefik, Caddy,
  nginx, AWS ALB, HAProxy).

### Mitigations

- **Embedded uploader: cap concurrent files at 1.** Pre-fix, the
  upload queue ran `floor(DEFAULT_UPLOAD_QUEUE_SIZE / 2) = 2` files
  in parallel, each driving 4 in-flight 16 MB UploadPart requests
  via `@aws-sdk/lib-storage`. Two large files queued together
  produced 8 × 16 MB = 128 MB of concurrent body data through the
  reverse proxy, with each part's slice of the upload pipe
  spread across more streams — making it more likely an individual
  part exceeds the 60 s default Traefik read-timeout. Solo uploads
  of equivalent or larger files succeeded — proven by a 160 MB
  upload that completed all 10 parts at ~43 s each in the same
  window where 294 MB and 358 MB files queued in parallel failed
  every part at exactly 60 000 ms (Coolify logs, 2026-05-08
  ~20:34 UTC). Setting `maxConcurrentFiles = 1` keeps the per-file
  4-part queue alone governing ingress pressure, so individual
  parts get fair allocation of the upload pipe and complete inside
  the 60 s default window even without the operator-side timeout
  fix. Belt-and-braces with the docs change above.

### Fixed

- **Form-POST upload rejected `acl=private`.** Browser presigned-POST
  builders (boto3, minio-js, aws-amplify) auto-include `acl=private`
  when the user constructs a presigned-POST without explicitly opting
  out. Pre-fix, the proxy returned `501 NotImplemented: POST form
  upload ACL overrides are not supported`. Now the field is silently
  accepted when the value is compatible with the proxy's owner-only
  default (`private`, `bucket-owner-full-control`,
  `bucket-owner-read`) — same semantics as `x-amz-acl: private` on
  regular `PUT object` operations (header silently ignored).
  Public-grant variants (`public-read`, `public-read-write`,
  `authenticated-read`) still return 501 because silently accepting
  them would lie about object visibility. Same logic applies to `acl`
  policy conditions inside the signed POST policy. New
  `is_compatible_canned_acl` pure function with truth-table unit
  tests; integration tests cover both the accept and the reject path.

## v0.9.17 — 2026-05-07

## v0.9.16 — 2026-05-07

### Correctness x-ray fix programme

A focused audit by five specialised investigators (concurrency, auth,
storage, HTTP/wire, error handling) surfaced ten distinct correctness
bugs ranging from durable on-disk drift to silent panics on
attacker-reachable input. All ten are now fixed; tests pin each
contract.

- **C-P0-1 / C-P1-1: DeleteBucket race with in-flight CompleteMultipartUpload.**
  `purge_uploads_for_bucket` no longer removes uploads in `Completing`
  state (returns `Err(count)` for the operator to retry); filesystem
  `ensure_dir` walks bucket-relative paths with non-recursive `mkdir`
  so `create_dir_all` can no longer silently resurrect a just-deleted
  bucket. Closes the data-resurrection class entirely.
- **E-P0-1: OAuth callback panic from `?next=` header injection.**
  Pre-fix, control bytes (CR/LF/NUL/0x01–0x1F/0x7F–0xFF) survived
  the `next` validator and crashed the OAuth callback when handed
  to `Response::builder().header(LOCATION, ...).unwrap()`. Now
  rejected up-front; defence-in-depth on the response build avoids
  panic even if the validator is later weakened.
- **S-P1-1: Anchor poisoning.** Removed the
  `!has_existing_reference` gate from the `max_delta_ratio` check.
  A dissimilar follow-up to a tiny anchor now stores as
  passthrough; the reference is preserved for delta siblings.
- **S-P1-2: Orphan reference on encode failure.** When
  `set_reference_baseline` succeeds and `encode_and_store`
  subsequently fails (codec saturated, codec panic, size cap), the
  freshly-minted reference is rolled back. Pre-fix it stayed durably
  on disk and poisoned every later PUT to the prefix.
- **S-P1-3: Filesystem fallback ETag.** Unmanaged files (no DG
  xattr) now get a synthetic hex-32 ETag derived from
  `(size, mtime)` instead of the literal `""`. Empty files use the
  canonical `d41d8cd9...`. Compare-and-swap clients now work after
  rsync/tar migrations that strip xattrs.
- **H-P1-1: RFC 7232 §6 conditional precedence.** `If-Match` now
  suppresses `If-Unmodified-Since` (and the `If-None-Match` /
  `If-Modified-Since` pair) on GET/HEAD per spec. Pre-fix, requests
  combining both headers got spurious 412s.
- **H-P1-3: Multi-range header.** Pinned the existing fall-back-to-
  full-GET behaviour with regression tests so the contract doesn't
  regress.
- **E-P1-1: Backend 503 SlowDown surfaces as 503, not 500.** New
  `StorageError::Throttled` variant routes through to
  `S3Error::SlowDown`, restoring the AWS-SDK retry/backoff contract.
- **E-P1-2: Usage scanner panic leak.** RAII guard ensures the
  dedup key is removed from `scanning` even on panic unwind. Pre-
  fix, any panic in `do_scan` permanently disabled scanning of that
  prefix until process restart.

A-P1-1 (form-POST `$key` policy variable parity drift) is documented
in source but kept at current semantics pending behavioural
verification against real AWS S3.

`cargo test --lib` 769 (was 746); +23 regression tests across nine
test modules. Clippy `-D warnings` clean on default features and
`--features s3s-adapter`. No env-var, schema, or wire-protocol
changes; backwards compatible.

## v0.9.15 — 2026-05-07

### CI and compatibility follow-up

- Stabilized `s3s` compatibility runs by skipping form POST compatibility assertions on
  the experimental `s3s` adapter path (feature remains validated on the primary adapter).
- Hardened full-flow Playwright smoke by asserting uploaded object visibility in the
  browse view, avoiding a flaky dependency on transient upload-queue status labels.

## v0.9.14 — 2026-05-07

### Multipart complete memory bound fix

- Fixed the CI-blocking `memory_test` regression by changing MPU relay policy to
  threshold-triggered promotion instead of always-relay for passthrough uploads.
- This preserves bounded-memory completes for normal passthrough MPU sizes while
  still enabling disk relay for large payloads.
- Added a relay-part passthrough path (`RelayedParts`) so complete can hand ordered
  part files to storage without forcing a monolithic assembled temp object.
- Filesystem storage now supports writing passthrough objects directly from ordered
  relay part files (`put_passthrough_parts`) in a single atomic temp+rename flow.

## v0.9.13 — 2026-05-07

### Multipart passthrough relay and cleanup hardening

- CompleteMultipartUpload now supports relay-backed passthrough completes for large
  payloads, avoiding monolithic in-memory assembly when delta reconstruction would be
  too expensive.
- Added passthrough file-store path in engine/storage (filesystem + S3) so relayed
  multipart payloads stream from disk into backend writes while preserving multipart
  ETag semantics.
- Multipart sweeper now reclaims stuck `Completing` uploads after a configurable
  timeout and removes orphan relay artifacts on startup + periodic sweeps.
- Added multipart sweep metrics and env knobs:
  `DGP_MULTIPART_SWEEP_INTERVAL_SECS`, `DGP_MULTIPART_SWEEP_MAX_AGE_SECS`,
  `DGP_MULTIPART_COMPLETING_TIMEOUT_SECS`, `DGP_MPU_DELTA_RECONSTRUCT_MAX_BYTES`.

### S3 form POST compatibility

- Added minimal SigV4 policy-based `multipart/form-data` object POST support on
  bucket endpoints for `create_presigned_post` flows.
- Implemented safe constraints with explicit `NotImplemented` errors for unsupported
  form features (e.g. ACL overrides, `success_action_*`, session-token policy forms).
- Added compatibility tests for successful presigned form POST upload and unsupported
  form-option rejection behavior.

### Coverage for relay and reclaim behavior

- Added S3-backend integration coverage for large multipart passthrough completes.
- Added startup orphan relay cleanup integration coverage.
- Added completing-timeout reclaim integration coverage to verify stuck uploads are
  reclaimed and removed.

## v0.9.12 — 2026-05-07

### Upload reliability and UX

- Browser uploads now use managed self-signed multipart upload (`@aws-sdk/lib-storage`)
  with bounded concurrency and per-part retries, replacing single-request large PUTs.
- UI error normalization now maps gateway/plaintext failures during long uploads into
  explicit 502/503/504 guidance instead of parser/deserialization noise.

### Multi-backend bucket creation

- Added admin API support to create a bucket pinned to a selected backend
  (`POST /_/api/admin/buckets`) and wired the browser create-bucket flow to use it.
- Create-bucket backend selector in the sidebar now uses `SimpleSelect` (no Ant popup
  dependency), matching the rest of the embedded UI dropdown policy.

## v0.9.10 — 2026-05-06

## v0.9.11 — 2026-05-06

### Browser UI and admin

- Open-access mode: admin bootstrap login now seeds anonymous S3 session credentials so a
  hard refresh does not strand the embedded file browser without a working SDK client.
- Connect / session flow refinements (capabilities, reconnect, config-DB mismatch handling).
- Replaced the browser-lift banner with a lighter session tip; small copy and layout tweaks
  across browse chrome, inspector, and bulk actions.
- Admin navigation: **Recovery** is renamed to **Backup** (route unchanged:
  `/_/admin/configuration/recovery`).

### Testing

- Added Playwright **full-flow** E2E (bucket create, upload, admin login, sign-out, reconnect,
  object still visible); `e2e-smoke.sh` runs the full `e2e/` suite.

## v0.9.9 — 2026-05-05

## v0.9.8 — 2026-05-05

### Admin IAM and storage-path authoring

- Admin UI: grouped autocomplete for IAM resource patterns and LIST condition
  prefixes (listed prefixes vs per-user placeholders), with clearer section
  layout and plain-language help.
- Admin UI: access-section YAML modal explains empty `access: {}` responses
  when IAM state lives in the encrypted config database.
- `storagePath` helpers, prefix listing for suggestions, and a small Node
  regression script for path formatting rules.

### IAM policy variables (proxy)

- Policy variables such as `${username}` and `${access_key_id}` in resource
  patterns and `s3:prefix` conditions, with safe cloning (no glob corruption).
- Admin read APIs and config DB plumbing for extended permission rows used by
  the UI.
- Documentation updates for SigV4, IAM conditions, and declarative IAM.

### Reliability

- Test harness unsets `DGP_BOOTSTRAP_PASSWORD_HASH` and
  `DGP_ADMIN_PASSWORD_HASH` in the child process so developer shells cannot
  override the test config and break admin login tests.

## v0.9.7 — 2026-05-04

### Lifecycle policies, event outbox, and replication operations

- Added lifecycle v2 support for expiring objects, transitioning objects
  between storage classes/backends, previewing planned actions, and surfacing
  lifecycle state through the admin UI/API.
- Added a durable object-mutation event outbox with delivery/requeue flows,
  diagnostics, internal-only failed-count handling, and admin UI controls for
  inspecting and retrying stuck events.
- Added scheduled replication coordination with leases/progress tracking so
  multi-instance deployments can run replication without duplicate workers.
- Shipped Helm chart and Kubernetes deployment docs for running DeltaGlider
  Proxy with persistent config, ingress, and operational defaults.

### Routing backend and admin UI polish

- Fixed routed-bucket listing semantics so virtual buckets preserve their
  backend origin and duplicate real bucket names follow request-routing
  priority: explicit route, default backend, then stable backend order.
- Added an admin bucket-origin endpoint and browser sidebar backend badges for
  local, Hetzner, AWS, and generic S3 backends. The icons appear beside bucket
  names in the left bucket sidebar after login.
- Tightened admin/browser spacing in section headers, tab headers, and section
  overview pages so dense configuration pages waste less vertical space.

## v0.9.6 — 2026-05-01

## v0.9.5 — 2026-05-01

## v0.9.4 — 2026-04-30

## v0.9.3 — 2026-04-30

## v0.9.2 — 2026-04-30

## v0.9.1 — 2026-04-30

### Marketing site + release docs refresh

- Added a GitHub Pages marketing minisite under `marketing/` with SSG,
  sitemap/robots generation, SEO smoke checks, strict screenshot validation,
  and a dedicated `marketing-pages` workflow.
- Reworked product positioning around the current release stories:
  repeated binary storage, regulated use of cheap/untrusted S3-compatible
  backends via proxy-side encryption, lower-cost S3 SaaS with a portable
  enterprise control plane, and MinIO migrations where storage is available
  but IAM/policy/operations are missing.
- Added marketing pages for About, Privacy, Terms, artifact storage,
  regulated workloads, cheaper S3 SaaS control-plane use, and MinIO
  migration.
- Refreshed product screenshots and added required screenshot checks for
  `filebrowser`, `analytics`, `iam`, `advanced_security`, `bucket-policies`,
  and `object-replication`.
- Updated release-facing markdown to reflect shipped soft bucket quotas,
  object replication with delete replication, and the current proxy-side
  encryption story.

### Fourth-wave correctness fixes (SigV4 integrity + replication provenance + stubs)

Eight findings from the latest review. Two highs are silent
correctness/security failures; the rest tighten honesty in stub
handlers and replication-control endpoints.

**H1 — SigV4 didn't verify the signed payload hash against the body**
A credentialed client could sign hash A and ship body B; the
signature was computed over the canonical-request which only sees
the header value. SigV4's integrity contract requires the receiver
to verify the body downstream — we documented that as a future
guarantee but never implemented it. Fix: the auth middleware
stashes the signed `x-amz-content-sha256` value in a
`SignedPayloadHash` request extension; `put_object_inner` and
`upload_part` recompute the body's SHA-256 and constant-time-compare.
Mismatch → 400 BadDigest. UNSIGNED-PAYLOAD and STREAMING-* sentinels
are recognised and skip verification (they have their own contracts;
see aws_chunked.rs for the streaming variant we don't yet validate
end-to-end). Three integration tests cover signed-mismatch reject,
unsigned-payload pass-through, and the signed-match happy path.

**H2 — replication delete pass deleted unrelated destination objects**
Pre-fix, `replicate_deletes=true` listed every key under
`destination.prefix`, mapped each back to source via prefix-rewrite,
and deleted on source-NoSuchKey. With no provenance marker, an
operator-placed object or a sibling rule's data could be wiped.
Fix: every replicated object carries a `dg-replication-rule = <name>`
user-metadata key. The delete pass only considers candidates whose
metadata carries THIS rule's marker; HEAD-fallback is used when the
listing didn't surface user-metadata; HEAD failure preserves
(false-delete is much worse than a leftover). Integration test seeds
both replicated AND manual objects on destination, runs replication,
then deletes a source key; verifies the replicated key gets deleted
on the next run while the manual one survives.

**M1 — pause/resume created ghost rule rows**
Both handlers called `replication_ensure_state` BEFORE looking up
the rule in config, so a request for a non-existent rule inserted
a state row even though the response was 404. Fix: new
`rule_in_config()` helper runs first; ensure_state only fires
when the rule actually exists. Test verifies that 404 on a ghost
rule leaves the overview clean (no orphan row).

**M2 — run-now bypassed enabled flags**
`replication.enabled=false` and `rule.enabled=false` were honoured
by the (future) scheduler but admin-triggered run-now ignored
both. Fix: explicit gates that 409 with a descriptive message.
Two tests cover the global and per-rule cases.

**M4 — ACL/versioning PUT stubs returned fake 200**
`PUT /bucket?acl`, `PUT /bucket?versioning`, and `PUT /bucket/key?acl`
returned 200 OK while silently discarding the request body. Clients
believed grants/versioning had been applied. Fix: all three return
501 NotImplemented (preceded by a bucket/object existence check so
404 wins when the target is missing). Five integration tests cover
both 501-on-existing and 404-on-missing.

**L1 — tagging PUT/DELETE returned 501 even on missing target**
The previous wave fixed GET ?tagging precedence; PUT/DELETE were
still 501-first. Fix: each calls head/head_bucket before returning
501 so NoSuchKey/NoSuchBucket wins. Three tests cover PUT-on-missing,
DELETE-on-missing, and DELETE-on-existing-object (still 501).

**M3 verified intact** — bucket-subresource existence checks (?location,
?versioning, ?uploads) added in the previous wave still in place.

**L2 verified intact** — `size_is_known = file_size > 0 || !md5.is_empty()`
discriminator in `build_object_headers` correctly emits
`Content-Length: 0` for known-zero managed objects.

Tests: 7 new integration in `replication_test.rs` and `s3_correctness_test.rs`,
3 new auth integration tests in `auth_integration_test.rs`. Full
suite: 659 lib + 28 s3_correctness + 8 replication + 28 auth +
existing suites green. Clippy clean.

### Third-wave correctness fixes (replication + S3 conditionals + headers)

Nine findings from a follow-up review of the replication v1 commits
plus a couple of latent bugs in PUT / bucket subresource paths.

**H1 — replication only copied the first page**
`run_rule` listed one page with `batch_size`, copied it, finished
`succeeded`, and never resumed. A bucket with 50k keys and
`batch_size=100` was 99.8% unreplicated while the dashboard reported
success. Fix: full pagination loop. Per-page `continuation_token`
persisted via `replication_set_continuation_token` so a crash mid-
run resumes from the last batch. Cleared on a clean complete pass.
Bound `MAX_PAGES_PER_RUN = 10_000` defends against pagination
loops in pathological backends. Integration test seeds 17 objects
with `batch_size=5` (≥4 pages).

**H2 — replicate_deletes was config-only, no implementation**
The flag was validated, documented, and ignored. Fix: new
`run_delete_pass` runs after the forward copy when
`rule.replicate_deletes`. Paginates the destination prefix, HEADs
each key on source, deletes destination on `NoSuchKey` source.
Other source-HEAD errors preserve the destination key (false-
delete is worse than a leftover). Skips the delete pass when the
forward pass hit a fatal error (otherwise a transient list
failure could trigger a destination-wide wipe). Integration test
seeds an orphan and verifies it's deleted while legitimate keys
survive.

**H3 — replication lost multipart-ETag identity**
`copy_one` always called plain `engine.store`, so a destination
HEAD returned a fresh full-body MD5 instead of the source's
`"abc-N"` multipart format. Fix: when source's
`FileMetadata.multipart_etag` is `Some`, route through
`engine.store_with_multipart_etag` (the H1 helper from the prior
wave). Integration test creates a real multipart upload on
source, replicates, and asserts source/destination ETags match.

**M1 — replication status="succeeded" with partial failures**
Pre-fix the status only flipped to `failed` when EVERY copy
errored, so dashboards reading `last_status` got a silent partial
failure. Fix: status is `failed` whenever ANY object copy or
delete errored (or a fatal list/planner error happened); else
`succeeded`. The per-object failure ring still captures the full
error list; the status string is now just an honest summary.

**M2 — PUT Object ignored conditional headers**
`If-Match` / `If-None-Match` / `If-Modified-Since` /
`If-Unmodified-Since` were silently dropped, breaking
compare-and-swap and the canonical `If-None-Match: *` idempotent-
create primitive. Fix: new `evaluate_put_conditionals` runs
BEFORE `engine.store` and 412s on any precondition failure. AWS
PUT semantics: all four return 412 (no 304 — that's GET-only).
Two integration tests cover idempotent-create + CAS.

**M3 — bucket subresources answered for ghost buckets**
`GET ?location` / `GET ?versioning` / `GET ?uploads` returned 200
for buckets that didn't exist. Fix: new `require_bucket_exists`
helper at the top of each subresource branch. Three integration
tests pin the 404 contract.

**M4 — tagging stubs returned 501 even for missing resources**
The 501-NotImplemented stubs at GET `?tagging` (object + bucket)
swallowed the head-fail with `let _ = ...; // drain error` and
returned 501 unconditionally. AWS returns 404 first in this case.
Fix: propagate the head error so 404 NoSuchKey/NoSuchBucket wins.
Two integration tests pin the precedence.

**L1 — zero-byte managed objects omitted Content-Length: 0**
`build_object_headers` only emitted Content-Length when
`file_size > 0`, conflating "unknown streaming size" with "known
zero". Clients waiting for the response body got hung up on the
missing terminator for empty managed objects. Fix: new
discriminator `size_is_known = file_size > 0 || !md5.is_empty()`.
Managed objects always carry the canonical empty-MD5
(`d41d8cd98f00b204e9800998ecf8427e`) for empty content, so the
known-zero branch now emits `Content-Length: 0` while the
unknown-streaming branch (empty md5 + file_size = 0) still
omits it for chunked-transfer compatibility.

**L2 — copy-source conditional combos drifted from AWS spec**
AWS S3 CopyObject pairs `if-match` ↔ `if-unmodified-since` and
`if-none-match` ↔ `if-modified-since` with **positive-header
precedence**: when if-match passes, the date check is ignored
entirely. Pre-fix, our linear evaluator rejected requests AWS
would have accepted. Fix: explicit pair-aware evaluator —
if-match present → if-unmodified-since suppressed; if-none-match
present → if-modified-since suppressed. Solo-header behaviour
unchanged. Integration test verifies the if-match-passes-with-
stale-if-unmodified-since combination.

Tests (3 unit + 11 integration new): all under
`src/replication/worker.rs`, `tests/replication_test.rs`,
`tests/s3_correctness_test.rs`. Full suite:
659 lib tests + all integration green. Clippy clean.

### Lazy bucket replication (v1: run-now via admin API)

First cut of scheduled source→destination replication. Built around
the invariant that all copies route through `engine.retrieve` →
`engine.store`, so replication is transparent to per-backend
encryption and delta compression. Operators author rules in YAML
(`storage.replication.rules[]`); runtime state (progress, history,
failures) lives in the config DB.

Scope of this commit stream:

- **Config shape**: new `ReplicationConfig` / `ReplicationRule` /
  `ReplicationEndpoint` / `ConflictPolicy` types with full YAML
  round-trip. Static validation (rule-name regex, humantime
  interval parsing, minimum intervals, batch-size bounds, glob
  compilation) + multi-hop cycle detection in `Config::check`.
- **Pure planner**: `rewrite_key` + `should_replicate` + `plan_batch`
  in `src/replication/planner.rs` — I/O-free, heavily unit-tested
  (15 tests covering the conflict matrix, glob filtering, DG-internal
  skip, directory-marker skip).
- **Persistent state** (`ConfigDb` schema v6): new
  `replication_state` / `replication_run_history` /
  `replication_failures` tables. Boot-time `reconcile_on_boot`
  sweeps zombie `status='running'` rows from a prior crashed
  process. Rules removed from YAML CASCADE-delete their history.
- **Worker**: `src/replication/worker.rs::run_rule` — executes one
  pass of a single rule. Takes `Arc<Mutex<ConfigDb>>` and
  reacquires the lock at each sync boundary so the handler future
  stays `Send` (rusqlite's `Connection` is `!Sync`).
- **Admin API** (session-gated, not IAM-gated):
    - `GET  /_/api/admin/replication` — overview of all rules + state
    - `POST /_/api/admin/replication/rules/:name/run-now` — trigger
      a synchronous run; returns 409 Conflict on a paused rule
    - `POST /_/api/admin/replication/rules/:name/pause` + `/resume`
    - `GET  /_/api/admin/replication/rules/:name/history?limit=N`
    - `GET  /_/api/admin/replication/rules/:name/failures?limit=N`

YAML shape:

```yaml
storage:
  replication:
    enabled: true
    tick_interval: "30s"
    max_failures_retained: 100
    rules:
      - name: prod-to-backup
        enabled: true
        source: { bucket: prod-artifacts, prefix: "" }
        destination: { bucket: backup-artifacts, prefix: "" }
        interval: "15m"
        batch_size: 100
        replicate_deletes: false        # default
        conflict: newer-wins            # newer-wins | source-wins | skip-if-dest-exists
        include_globs: []
        exclude_globs: [".dg/*"]
```

**Scope that landed in follow-up commit streams:**
- Background scheduler loop, periodic ticks, continuation-token
  resumption of long runs, and graceful shutdown.
- Delete replication (`replicate_deletes: true`) with provenance
  markers so only objects written by the same rule are delete
  candidates.
- Admin UI panel for object replication. Multi-hop copies remain out
  of scope.

Dependency added: `humantime = "2"`.

Tests: 15 unit (planner) + 8 unit (state_store) + 2 unit (worker)
+ 2 integration (end-to-end via spawned proxy). Clippy clean.

### Second-wave correctness fixes (H1/H2 + M1–M4 + L1)

Seven additional findings from a follow-up review of the multipart,
copy, tagging, and pagination surfaces.

**H1 — Multipart ETag was inconsistent across Complete vs HEAD/LIST**
CompleteMultipartUpload returned `"md5(concat)-N"` but the persisted
FileMetadata carried a fresh full-body MD5. Clients caching the
Complete ETag as an If-Match precondition hit 412 on the next write.
Fix: new `FileMetadata.multipart_etag: Option<String>` threaded
through `engine.store_with_multipart_etag` / `store_passthrough_
chunked_with_multipart_etag`; `etag()` returns the override when set.
Persisted on both backends (xattr round-trip, S3 user-metadata
`dg-multipart-etag`).

**H2 — DeleteBucket ignored active multipart uploads**
DeleteBucket returned 204 with MPU state still alive for that bucket.
After the delete, ListMultipartUploads reported ghost uploads and
UploadPart (M1 below) silently accepted bytes into the orphan state.
Fix: `MultipartStore.count_uploads_for_bucket` gate in the handler;
409 BucketNotEmpty with MPU wording in the error message.

**M1 — UploadPart / UploadPartCopy didn't check bucket existence**
The C2 wave added `ensure_bucket_exists` to Initiate and Complete but
missed the in-between part upload paths. Attacker could Initiate, have
the bucket deleted, and keep feeding parts. Fix: both UploadPart and
UploadPartCopy now call `ensure_bucket_exists` (UploadPartCopy also
checks the source bucket).

**M2 — CopyObject ignored x-amz-copy-source-if-\* preconditions**
Pre-fix, the four copy-source headers were read from the request but
never evaluated — clients saying "copy only if source is still vX"
got unconditional copies. New pure
`check_copy_source_conditionals(headers, source_metadata)` evaluates
`if-match` / `if-none-match` / `if-modified-since` /
`if-unmodified-since` per AWS spec (all violations return 412, even
the none-match/modified-since variants that would normally be 304
on GET). Wired into both `copy_object_inner` and `upload_part_copy`.

**M3 — invalid x-amz-metadata-directive silently became COPY**
Any value other than case-insensitive `REPLACE` fell through to
`COPY`. A typo like `REPLAC` succeeded with source metadata
preserved — the opposite of the client's intent. Now rejected with
`InvalidArgument` citing the bad value.

**M4 — tagging stubs returned fake 200 while discarding tag state**
Object and bucket PUT/GET/DELETE ?tagging used to return 200/empty
`<TagSet/>`, silently dropping tags the client attached. Clients
using tags for lifecycle, compliance labels, or ABAC would read them
back empty and assume something wiped them. All five handlers now
return 501 NotImplemented — honest "not supported."

**L1 — ListParts / ListMultipartUploads pagination lied**
`max_parts` and `max_uploads` were hardcoded to 1000 with
`is_truncated=false` and empty markers, regardless of input. An
upload with >1000 parts silently dropped the tail. Fix: full
pagination support — `ObjectQuery` + `BucketGetQuery` accept
`max-parts`/`part-number-marker` and
`max-uploads`/`key-marker`/`upload-id-marker`. New paginated helpers
`MultipartStore.list_parts_paginated` + `list_uploads_paginated`
implement tuple-cursor semantics matching AWS.

**Tests**: 5 unit (types) + 2 integration (multipart_etag_test) for
H1, plus 10 integration tests in `tests/s3_correctness_test.rs`
covering H2/M1/M2/M3/M4/L1. 618 lib tests + all integration green.
Clippy clean.

### Security hardening — adversarial review findings (C1–C4 + E1/E2/E4)

A static adversarial review surfaced four critical vulnerabilities and
four edge-case hazards. Every confirmed finding is fixed with
regression tests. No breaking changes for well-behaved clients;
behavioural tightening on attack paths.

**Critical — C1: IAM LIST bypass**
A user with policy `{ resources: ["bucket/alice/*"] }` calling
`GET /bucket?list-type=2&prefix=` previously received every key in
the bucket, because the middleware's `can_see_bucket` fallback
admitted the request and the handler returned unfiltered engine
output. Fix: new `ListScope` request extension marks LIST
authorisations as `Unrestricted` or `Filtered { user }`. When
Filtered, the handler post-filters each key and CommonPrefix
through `user.can(Read|List, bucket, key)`. Unscoped admins pay no
filter cost. A `x-amz-meta-dg-list-filtered: true` response header
signals filtered pages. 10 unit + 5 integration tests pin the matrix.

**Critical — C2: implicit bucket creation via PUT**
`PUT /new-bucket/key` on the filesystem backend previously
succeeded, silently creating the bucket directory as a side effect
of `ensure_dir` → `create_dir_all`. Bypassed `s3:CreateBucket`
equivalence and diverged from the S3 backend contract. Fix: handler
precheck `ensure_bucket_exists` on PUT / COPY (both ends) / Create
+ Complete multipart; backend-level `require_bucket_exists` refuses
writes when the bucket root is missing. 9 tests (5 unit + 4
integration) including filesystem-level "no directory was created"
assertions.

**Critical — C3: multipart in-memory DoS**
`upload_part` previously accepted arbitrarily many parts of
arbitrary size, capped only at Complete-time. Attacker opens
`DGP_MAX_MULTIPART_UPLOADS` (default 1000) uploads and fills each
— process OOMs. Three-layer mitigation: per-upload size cap
(cumulative rejects over `max_object_size`), global in-flight byte
counter (configurable via `DGP_MAX_TOTAL_MULTIPART_BYTES`,
defaulting to `max_object_size * max_uploads / 4`), and idle-TTL
sweeper (configurable via `DGP_MULTIPART_IDLE_TTL_HOURS`, default
24h). Sweeper preserves `Completing` uploads regardless of age.

**Critical — C4: multipart complete/abort race**
Pre-fix, `complete()` set a `completed: bool` under a write lock
then released; the handler then awaited `engine.store*`. During
that await, `abort()` happily removed the upload and returned 204
even though the object was about to land. Fix: replace with a
2-state `MultipartState::{Open, Completing}` enum; abort returns
`InvalidRequest` when state is Completing; handler now calls
`finish_upload` on store success or `rollback_upload` on failure.
8 unit tests cover every legal and illegal transition.

**Hygiene — E1: recursive DELETE no longer materialises full listing**
`DELETE /bucket/prefix/` (trailing slash) previously called
`list_objects(..., u32::MAX, ...)`, materialising the full prefix
in memory before deleting anything. Fix: paginate in 1000-key
windows. Memory stays O(page_size) regardless of prefix depth.
Integration test seeds 1100 objects to exercise the second page.

**Hygiene — E2: conformance marker for `get_passthrough_stream_range`**
The trait's default impl buffers the full object — correct as a
fallback, disastrous as the hot path for a ranged GET. Added a
source-walk conformance test that fails if any in-tree
`impl StorageBackend for X` block omits the override. Prevents a
new backend (future B2, GCS, etc.) from silently inheriting the
default.

**Hygiene — E4: sanitise internal error text to S3 clients**
Backend errors like `StorageError::Other` (with filesystem paths or
MinIO debug strings) and `EngineError::ChecksumMismatch` (with
computed + expected SHA hashes) used to get stringified into error
XML. Fix: new `sanitise_for_client` helper returns a generic
"Internal server error" to the client while logging full detail to
`tracing::error!` under a `dgp::sanitised_error` target.

Env-var knobs added:
- `DGP_MAX_TOTAL_MULTIPART_BYTES` (bytes, defaults to
  `max_object_size * max_uploads / 4`)
- `DGP_MULTIPART_IDLE_TTL_HOURS` (hours, default 24)

**Tests**: 613 lib tests + 19 new integration tests green. Clippy
clean.

**Deferred to a follow-up PR**: E3 (SigV4 chunk-signature
verification) ships under a feature flag.

### Declarative IAM — quality pass + convenience endpoints

Follow-up to the initial 3c.3 shipment (see below). Two reviews
(clean-code hygiene + correctness x-ray) surfaced 10 findings; the
real ones are fixed with regression tests, and two long-promised
operator-convenience endpoints land here:

**Correctness fixes**

- **Critical — mapping_rules wipe on idempotent re-apply**
  (`src/config_db/declarative.rs`). The old `Vec` + ambiguous helper
  couldn't distinguish "YAML matches non-empty DB, keep" from "YAML
  empty, wipe DB". Replaced with an explicit `MappingRulesAction::
  {Keep, ClearAll, ReplaceWith(Vec)}` enum set by `diff_iam`. Before
  the fix, every GitOps reconcile loop on a non-empty rule set
  silently wiped the table — next OAuth login had no mappings.
  Regression tests pin the tri-state matrix.

- **High — `permissions_equal` now normalises case before compare**.
  YAML authored with `effect: "allow"` used to mark every user as
  changed on every apply (DB stores canonical `"Allow"`). The diff
  now normalises both sides first.

- **High — misleading docs on `${env:NAME}` syntax**. The docs
  claimed env-var substitution worked; no implementation exists.
  Docs amended to reflect reality ("plaintext or materialise from
  secret manager at deploy time"); env-substitution stays on the
  roadmap for a later phase.

- **Medium — access-key swap validation**. A YAML that swaps
  access_keys between two surviving DB users now surfaces as a
  clean validation error ("user 'alice' collides on access_key_id
  with existing DB user 'bob'") instead of an ugly mid-transaction
  SQLite UNIQUE failure.

- **Medium — short-circuit step 4c on unrelated PATCHes**.
  `apply_config_transition` used to run the full reconcile +
  `rebuild_iam_index` + `trigger_config_sync` on every PATCH in
  declarative mode, even ones that only touched `log_level` or
  `cache_size_mb`. Now short-circuits when the IAM fields are
  unchanged from the previous config.

- **Low — no-op reconcile no longer triggers S3 sync upload** or
  surfaces a spurious "reconciled:" warning. Idempotent GitOps
  loops now leave the sync bucket alone.

**Hygiene**

- `ReconcileStats::audit_entries() + summary_line()` collapse a
  10-block audit-log loop + two independent format strings into
  single helpers.
- `replace_group_permissions` + `replace_user_permissions` are
  now 3-line delegates to a shared `replace_permissions(tx, table,
  fk, owner_id, perms)`.
- Vestigial `mapping_rules_need_clearing` helper (the bug's
  surface) is gone.

**Operator convenience**

- **Reconciler preview on `/validate`**. `POST /_/api/admin/config/
  section/access/validate` with a declarative-mode body now
  returns a preview warning line: `"declarative IAM preview:
  users(+1/~2/-0) groups(+0/~1/-0) providers(+0/~0/-0)
  mapping_rules=keep"`. The admin-UI's ApplyDialog surfaces it
  under Warnings. Runs the same `diff_iam` the live apply does
  — preview can't drift from reality. Also previews the
  empty-YAML gate refusal so operators catch the problem at
  dry-run time.

- **Export-as-declarative endpoint**. `GET /_/api/admin/config/
  declarative-iam-export` returns a self-contained `access:`
  YAML fragment with `iam_mode: declarative` + populated
  `iam_users` / `iam_groups` / `auth_providers` /
  `group_mapping_rules` projected from the current DB. Secrets
  redacted (operator wires via env). Roundtrip contract:
  exported YAML (with secrets re-injected) → PUT is an
  idempotent no-op. Makes Workflow A ("import existing DB into
  GitOps") a one-button operation instead of hand-assembly.

580 unit tests + 10 declarative integration tests + all encryption
integration tests green. Clippy `-D warnings` clean. Rustfmt clean.

### Declarative IAM reconciler (Phase 3c.3)

`iam_mode: declarative` now actually reconciles. Previously it was a
pure lockout (admin-API IAM mutations returned 403, but nothing synced
YAML → DB). The reconciler runs on every `/config/apply` or
section-PUT on `access` when the target mode is Declarative:

- **Pure diff first, side effects second.** `diff_iam` validates the
  YAML (unique names, valid group refs, valid permissions, no
  access-key collisions, no reserved `$`-prefixed names) and computes
  creates / updates / deletes. Any validation failure returns an
  error with ZERO DB writes.
- **Atomic apply.** `apply_iam_reconcile` runs all mutations in a
  single SQLite transaction. Partial failures roll the whole
  reconcile back; state never observed mid-apply.
- **ID preservation.** Users and groups are matched by NAME, not by
  DB id. Rotating an access key in YAML is an UPDATE that preserves
  the row id — so `external_identities` linked to that user stay
  valid. `external_identities` themselves are NOT reconciled (they
  are runtime OAuth byproducts) but ARE cascade-deleted when a
  YAML-authoritative delete removes the user or provider they
  reference.
- **Empty-YAML gate.** A `gui → declarative` flip with empty
  `iam_users` / `iam_groups` is refused — it would wipe the DB.
  Declarative → declarative with empty YAML is allowed
  (operator deliberately clearing all IAM).
- **Audit trail.** Every mutation emits an `iam_reconcile_*` audit
  entry (`_user_create` / `_update` / `_delete`, same for groups
  and providers, plus `_mapping_rules_replaced`).

Wire shape: `access.iam_users` / `iam_groups` / `auth_providers` /
`group_mapping_rules` on `AccessSection`. Users reference groups by
NAME; mapping rules reference providers and groups by NAME. IDs are
ephemeral and must not appear in YAML.

See `docs/product/reference/declarative-iam.md` for the full
walkthrough (including both workflows — importing an existing
populated DB, or authoring fresh IAM from YAML — and the complete
adversarial-edge table).

### Backends panel: legacy singleton now surfaces correctly

`GET /api/admin/backends` used to return an empty list when the
config used the legacy `storage.backend` singleton (vs the named
`storage.backends` list), so the admin UI showed "No named backends.
Using legacy single-backend mode." while the proxy was actively
serving. `GET /api/admin/config` already synthesised a `"default"`
entry to keep the UI functional elsewhere; `/backends` now does the
same.

Synthesised entries carry `is_synthesized: true` in the response so
the UI can disable destructive actions (they don't correspond to a
real `cfg.backends[]` row; `DELETE` would 404). The Backends panel
renders them with a "LEGACY SINGLETON" badge and no Delete button.

## v0.8.10

A QA-focused release. No user-facing behaviour changes in the S3 API
or delta codec. Two new admin endpoints, targeted new coverage for
hot paths, and a sharper test suite overall.

### New admin affordances

- **`POST /api/admin/config/sync-now`** — operator-triggered pull
  from the config-sync S3 bucket. Previously only reachable by
  waiting up to 5 minutes for the periodic poll. Useful for
  multi-replica deployments wanting immediate IAM propagation after
  an out-of-band mutation. Returns 404 when `config_sync_bucket` is
  unset, 200 with `{downloaded, status}` otherwise.
- **`GET /api/admin/iam/version`** — monotonic counter bumped on
  every IAM index rebuild (user/group CRUD, OAuth provider change,
  mapping-rule edit). Public on purpose — exposes only an opaque
  number. Powers the `wait_for_iam_rebuild` test barrier and is
  generally useful for scripting "wait for propagation."

### Shared helper moved into the library

`reopen_and_rebuild_iam` relocated from `src/startup.rs` (binary)
to `src/config_db_sync.rs` (library) so the admin `sync-now`
handler can reach it without duplicating DB-reopen + IAM-rebuild
logic. Behaviour unchanged; callers (startup, periodic poller,
sync-now) funnel through one path.

### Test posture overhaul (internal)

Not user-visible but worth recording because it affects CI + dev
loop durability:

- **Deterministic IAM rebuild barrier** (`wait_for_iam_rebuild`)
  replaces two `tokio::time::sleep(1s)` calls in
  `auth_integration_test.rs`. Auth suite went from ~3.5s to ~1.5s
  and is no longer flake-prone on slow CI runners.
- **6 new unit tests** for `classify_s3_error` / `classify_get_error`
  in `storage/s3.rs` — zero unit tests before, now covers the
  Hetzner/Ceph 403-for-missing-bucket quirk, object-level 403
  preservation, and NoSuchKey → NotFound mapping.
- **7 `test_create_bucket_*` integration tests replaced by 3 unit
  tests** in `handlers/bucket.rs` + property-based coverage via
  `proptest` (new dev-dep). ~1500 random cases per run, 0.08s.
- **9 S3-backend duplicate tests deleted** from
  `tests/s3_backend_test.rs` (verified trait behaviour already
  covered by the filesystem-backed suites). Kept 2: SDK-plumbing
  smoke + real delta+S3 interaction.
- **6 of 10 public-prefix LIST integration tests removed** — unit
  tests in `api/auth.rs` and `admission/evaluator.rs` already cover
  the policy-match shape. Kept: no-slash AWS-CLI bug regression,
  false-parent denial, partial-public root denial, admin sees all.
- **2 new integration tests for metadata-cache invalidation** in
  `tests/optimization_test.rs` — covers PUT-overwrite and batch-
  delete paths that the docstring pinned but no test exercised.
- **4 new HA config-sync tests** (`tests/config_sync_ha_test.rs`)
  exercising the real sync code path: startup pull, sync-now
  propagation, ETag no-op, wrong-passphrase rejection.
- **3 new same-key concurrency tests** (`tests/concurrency_test.rs`)
  for double-`CompleteMultipartUpload`, cross-upload-ID isolation,
  and PUT-vs-DELETE state consistency.
- **3 new SigV4 security tests** (`tests/auth_integration_test.rs`)
  covering signed-header tampering, presigned-URL rejection after
  user disable, and unsigned-extra-header tolerance (spec
  compliance).
- **5 new unit tests for `src/startup.rs`** (was 0/650 LOC).
- **Coverage reporting in CI.** New `coverage` job runs
  `cargo-llvm-cov --lib` and publishes a summary table +
  lcov.info artifact. `continue-on-error: true` — signal, not a
  gate.
- **TestServer hardening.** `wait_ready` now checks
  `process.try_wait()` BEFORE the health probe, so a stray proxy
  holding the test port fails loudly (`lsof -i :<port>`) instead
  of silently intercepting requests.

### Internal hygiene

- **Shared `useSectionEditor` hook** in the admin UI collapses
  ~450 LOC of triplicated apply-flow boilerplate across
  AdmissionPanel, CredentialsModePanel, and the Advanced sub-
  panels into one ~220 LOC hook. Future section panels plug in
  rather than re-carrying the §F5 snapshot-at-validate fix etc.
- **`with_config_db()` wrapper** in `src/api/admin/mod.rs` shrinks
  the "get DB from state → lock → run op → log-and-500" admin
  handler boilerplate from 5–8 lines to 3. Migrated 8 handlers
  in `external_auth.rs`.
- **6 duplicate `default_*` fns** in `config_sections.rs`
  eliminated by making the `config.rs` versions `pub(crate)`.
  Round-trip test continues to guard against drift.

### Documentation

- **`CLAUDE.md` refreshed** against recent architecture drift.
  Two new sections: "Testability principles" (7 bullets with
  prior-art citations) and "When proposing architecture" (4
  anti-patterns to avoid).

### Metrics

- **Test count**: 467 → 487 unit/property/binary tests. Integration
  tests net −12 (22 deleted as redundant, 10 added for genuine
  gaps).
- **CI time**: neutral — slower startup-unit-test overhead (~0.5s)
  offset by ~2s saved in auth + bucket-name tests.

## v0.8.0

A major release. Two overlapping threads land together: the
**progressive-disclosure YAML config** (phases 0–3 of
the progressive config refactor plan)
and the first waves of the **admin UI revamp**.

### Configuration (progressive-disclosure YAML — phases 0–3)

- **YAML is now canonical.** `deltaglider_proxy.yaml` (four-section
  `admission / access / storage / advanced` layout) is preferred
  over `deltaglider_proxy.toml`. Both still load; TOML is
  deprecated with a `tracing::warn!` on every load (silence with
  `DGP_SILENCE_TOML_DEPRECATION=1`). See
  [How to upgrade](https://deltaglider.com/docs/how-to/upgrade).
- **Dual-shape loader.** Sectioned YAML (`admission:`/`access:`/
  `storage:`/`advanced:`) is transparent to the in-memory
  `Config` struct — the flat shape still loads unchanged.
- **Storage shorthand** — a single-backend deployment can write:
  ```yaml
  storage:
    s3: https://example.com
  ```
  which expands to a full `backend: { type: S3, ... }` at load
  time. Filesystem shorthand (`storage: { filesystem: /path }`)
  likewise. Long-form YAML stays valid; shorthand is operator
  convenience only.
- **Per-bucket `public: true`** shorthand expands to
  `public_prefixes: [""]`, and the canonical exporter collapses
  back when unambiguous. GUI "Public read" toggle maps 1:1 to the
  YAML.
- **Admission chain (operator-authored).** New
  `admission.blocks[]` wire format with `match` predicates
  (method / source_ip / source_ip_list / bucket / path_glob /
  authenticated / config_flag) and `action` variants
  (`allow-anonymous`, `deny`, `reject { status, message }`,
  `continue`). Evaluator dispatches live before the synthesized
  public-prefix blocks; reserved `public-prefix:*` name prefix;
  glob compile-check at parse time; 4096-entry cap on
  `source_ip_list`.
- **`access.iam_mode: gui | declarative`.** New lifecycle knob:
  `gui` (default) keeps the encrypted IAM DB as source of truth;
  `declarative` gates admin-API IAM mutation routes (the
  `require_not_declarative` middleware) behind 403 responses. A
  warn-level audit log line fires on every mode transition. The
  reconciler that sync-diffs DB to YAML in declarative mode is
  still Phase 3c.3; today declarative mode is a read-only
  lockout.
- **New admin endpoints** for GitOps + GUI round-trips:
  - `GET /api/admin/config/export[?section=<name>]` —
    canonical-YAML export with every secret redacted; scope-filter
    to one section when `section=` is present.
  - `POST /api/admin/config/validate` — dry-run a full YAML doc.
  - `POST /api/admin/config/apply` — atomic full-document apply,
    with runtime-secret preservation for redacted round-trips.
  - `POST /api/admin/config/trace` — evaluate a synthetic request
    against the live admission chain.
  - `GET /api/admin/config/defaults[?section=<name>]` — JSON
    Schema (via `schemars`) for the Config type, optionally scoped
    to one section for Monaco's per-editor schema.
- **Section-level admin API (Wave 1 of the UI revamp):**
  - `GET /api/admin/config/section/:name[?format=yaml]`
  - `PUT /api/admin/config/section/:name` — partial update,
    routes through the same `apply_config_transition` helper as
    field-level PATCH and document-level APPLY.
  - `POST /api/admin/config/section/:name/validate` — dry-run
    with a diff body (`{section: {field.path: {before, after}}}`)
    for the plan → diff → apply dialog.
  - `GET /api/admin/config/trace` — query-param variant for
    bookmarkable trace URLs.
  - `GET /api/admin/audit?limit=N` — recent entries from the
    in-memory audit ring (newest first; limit clamped to
    `[1, 500]`). Backs the Diagnostics → Audit log viewer
    (Wave 11).
- **CLI subcommands:**
  - `deltaglider_proxy config migrate <toml>` — TOML → YAML
    converter (emits canonical sectioned form).
  - `deltaglider_proxy config lint <yaml>` — offline schema +
    reference-resolution + dangerous-default warnings.
  - `deltaglider_proxy config defaults` — dump every default
    with its doc comment.

### Admin UI revamp (waves 1–11)

All ten waves of the admin UI revamp plan plus
a follow-on Wave 11 (audit log viewer) have landed as of this
release. Waves 1–3 shipped at tag time; waves 4–8 landed during
live-browser verification; waves 9 (Trace diagnostics), 10
(command palette + shortcuts help), 10.1 (finish §10 polish
items), and 11 (audit log viewer) shipped post-tag and are
rolled into the v0.8.0 entry so the `main` history is
self-describing. §9.1's Dashboard redesign was deferred — the
existing MetricsPage remained functional so the rewrite can
ship independently without blocking operators today.

- **Section-level API client helpers in `adminApi.ts`**:
  `getSection`, `putSection`, `validateSection`, `getSectionYaml`,
  `exportSectionYaml`, `getSectionSchema`, `getFullConfigSchema`.
- **New foundation components** ready for use in waves 4–7:
  - `FormField` — standardised label / YAML-path / help /
    default-placeholder / override-indicator / owner-badge wrapper.
  - `ApplyDialog` — the plan → diff → apply modal (§5.3).
  - `MonacoYamlEditor` — lazy-loaded Monaco + monaco-yaml with
    scoped JSON Schema and mobile fallback (§4.3, §10.4).
- **New hook `useDirtySection`** — per-panel dirty state backed
  by a module-level Set, with `useDirtyGlobalIndicators` for the
  `● ` tab-title prefix and `beforeunload` guard.
- **New sidebar** (`AdminSidebar`) — four-group IA
  (Diagnostics + Configuration). Nested sub-entries for Access /
  Storage / Advanced; amber dot on sections with unsaved edits.
- **URL scheme** — every admin page is a bookmarkable
  hierarchical URL:
  `/_/admin/diagnostics/dashboard`,
  `/_/admin/configuration/access/users`, etc. Legacy flat URLs
  (`/_/admin/users`, `/_/admin/backends`) keep working via
  `LEGACY_TO_NEW` in AdminPage.tsx.
- **Right-rail actions** (`RightRailActions`) visible on every
  Configuration page: Apply / Discard (gated on `dirty`) and
  Copy YAML (section-scoped). In practice the rail was
  simplified during Wave 3's adversarial review to copy-only —
  section-scoped paste and full-document Import/Export run from
  the `YamlImportExportModal` reached through the header actions.
- **YAML Import/Export modal** (`YamlImportExportModal`) reached
  from every admin page via the header actions. **IAM Backup**
  was renamed in the sidebar (was "Backup") to distinguish it
  from the YAML Import/Export surface: IAM Backup ships the full
  encrypted SQLCipher DB (users, groups, OAuth, mappings); YAML
  Import/Export ships the operator config document.
- **Admission block editor** (Wave 4, `AdmissionPanel`) — drag-
  to-reorder list of operator-authored blocks with Form ⇄ YAML
  toggle per row, inline validation matching the server rules
  (name charset, reserved `public-prefix:*` prefix, mutually
  exclusive `source_ip` / `source_ip_list`, 4xx/5xx `reject`
  status), and synthesized `public-prefix:*` blocks surfaced
  read-only below.
- **Access → Credentials & mode panel** (Wave 5) — the first
  screen on the Access section: iam_mode radio (gui /
  declarative with the Phase 3c.3 gap disclosed inline),
  authentication-mode dropdown, bootstrap SigV4 key pair with
  rotate-in-place, and a Change password link.
- **Storage → Buckets panel** (Wave 6) — per-bucket editor with
  tri-state Anonymous read access (None / Specific prefixes /
  Entire bucket). Selecting "Entire bucket" writes the compact
  `public: true` shorthand; "Specific prefixes" writes an
  explicit `public_prefixes` list. The GUI toggle maps 1:1 to
  the YAML.
- **Advanced panel sub-sections** (Wave 7) — the Advanced
  section is split into five dedicated sub-panels (Listener &
  TLS, Caches, Limits, Logging, Config DB sync), each with
  grouped forms, `🔁` restart-required badging, and monospace
  `from DGP_X_Y` chips on env-var-owned fields.
- **First-run setup wizard** (Wave 8) — five-screen guided
  onboarding at `/_/admin/setup`: backend pick → backend config
  (with live Test Connection for S3) → admin credentials →
  optional public bucket → review + apply. Routes to the
  Dashboard on success. Zero-to-working in under three minutes
  on a fresh install.
- **IAM source-of-truth banner** (`IamSourceBanner`) — surfaced
  on every Access sub-panel: explains in plain English whether
  the listed users/groups/providers are DB-managed (iam_mode:
  gui) or read-only because YAML owns the state (iam_mode:
  declarative).
- **AntD 6 shrink fix** — `theme.css` overrides the AntD 6
  radio/checkbox "shrink on click" default that was breaking
  Wave 4's match-action radio groups.
- **Admission trace panel** (Wave 9, `TracePanel`) — the
  `/_/admin/diagnostics/trace` placeholder is replaced by a real
  admission-chain debugger. Synthetic-request form (method /
  path / query / source IP / authenticated toggle), one-click
  example chips, and a result pane built around the Istio /
  Kiali "reason path" pattern: decision tag, matched-block name,
  resolved-request breakdown (method / bucket / key /
  list_prefix / authenticated), and Copy-as-JSON + Clear
  actions. Calls `POST /api/admin/config/trace` under the hood;
  no dirty state (pure read). A "How to read the output" info
  alert demystifies the panes for first-time users.
- **Command palette** (Wave 10, `CommandPalette`) — `⌘K` /
  `Ctrl+K` opens a fuzzy-filter palette over every entry in the
  four-group IA plus shell-scope actions (Export YAML, Import
  YAML, Setup wizard, Keyboard shortcuts, Back to Browser).
  Hand-rolled scorer (substring + subsequence, <50-line
  function); combobox ARIA with `aria-controls` /
  `aria-activedescendant`; group headings ("Recent" / "Navigate"
  / "Actions") rendered non-interactively so Arrow keys skip
  over them. Recent-items MRU (last 5) persists to localStorage
  and surfaces under the "Recent" heading on empty query.
- **Shortcuts reference modal** (Wave 10, `ShortcutsHelp`) —
  `?` opens a platform-aware shortcut list. Mac users see only
  `⌘` rows; Windows / Linux users see only `Ctrl` rows — no
  duplicate "same as ⌘K on non-Apple" noise rows. Detection via
  `navigator.userAgentData.platform` with `navigator.platform`
  + UA-string fallbacks (`platform.ts`). The listener itself
  still accepts BOTH modifiers so a Mac user on a PC keyboard
  still works.
- **`⌘S` / `Ctrl+S` → Apply dirty section** (Wave 10.1, §10.3).
  `useDirtySection.ts` gains `registerApplyHandler(section, fn)`
  + `useApplyHandler(section, fn, enabled)`; handlers are
  stacked per section so the most-recently-mounted panel wins
  when siblings share a section (Wave 5 master-detail).
  `AdminPage` dispatches `⌘S` via `requestApplyCurrent(
  sectionForPath(adminPath))`; falls through to the browser
  default when no handler is registered (Diagnostics pages, no
  dirty state). Wired into Admission, Credentials & mode, and
  all five Advanced sub-panels.
- **Mobile drawer** (Wave 10.1, §10.4) — below 900px the
  persistent sidebar collapses to an AntD Drawer that slides in
  from the left. Hamburger trigger lives in the header. Drawer
  auto-closes on navigation. `useIsNarrow` hook tracks the
  breakpoint live (rotate / devtools-toggle works without
  reload).
- **i18n scaffold** (Wave 10.1, §10.2, `i18n.ts`) — pass-through
  `t(key, fallback)` helper and matching `useT()` hook. Today
  returns `fallback ?? key` — no translation tables yet.
  Purpose: when we add a locale, we swap one file's internals
  and every existing call site continues to work.
- **Audit log viewer** (Wave 11, `AuditLogPanel`) — the admin UI
  now surfaces the server's audit trail at
  `/_/admin/diagnostics/audit`. Backed by a new in-memory ring
  in `src/audit.rs` (bounded `VecDeque<AuditEntry>`; default 500
  entries; override via `DGP_AUDIT_RING_SIZE`). Every
  `audit_log()` call pushes a sanitised copy onto the ring, so
  stdout / JSON log shippers see nothing change — the ring is
  supplementary. New `GET /api/admin/audit?limit=N` endpoint
  (session-gated; not IAM-gated — all admins see the same log).
  Panel renders a monospace table with colour-coded Action tags
  (red = `login_failed` / `delete`, green = `login`, etc.),
  free-text filter across every column, optional 3-second
  auto-refresh, and an "In-memory ring — not a compliance
  substitute" banner so operators don't mistake it for durable
  storage.
- **IAM Backup import preserves `external_identities`** (post-
  manual-review hardening). `POST /api/admin/backup` used to
  silently drop every OIDC identity binding; restoring a backup
  would orphan `user_id ↔ external_sub ↔ provider_id` links and
  returning OIDC users got re-provisioned as new accounts. Import
  now remaps `user_id` + `provider_id` through the existing ID
  maps and falls back to `groups.member_ids` / autoincrement
  heuristics for legacy backups that lack a `bu.id` field. New
  optional `BackupUser.id` field in exports. Idempotent: repeat
  imports skip existing `(provider_id, external_sub)` pairs.
  `ImportResult` gains `external_identities_created` +
  `external_identities_skipped` counters.
- **GUI polish** (post-manual-review round):
  * Groups create form closes and navigates to the Edit view after
    a successful create. Previously the form stayed open with
    stale fields; "+ New" appeared broken until a page reload.
  * ExtAuth mapping-rule "+ Add Rule" flushes pending edits on
    other rules BEFORE create + reload. Previously the reload
    overwrote the in-memory rules array, silently clobbering
    unsaved typing in sibling rows.
  * New mapping rules start with an empty `match_value` and a
    placeholder hint. Previously pre-filled with `*@example.com`
    as a literal default (forcing select-all + delete before typing).
  * Users list label reflects group inheritance: `N groups
    (inherited)` or `N rules · M groups` instead of a misleading
    "No access" for users who have group-inherited permissions.

### Bug fixes / correctness

- **`DGP_BOOTSTRAP_PASSWORD` env override.** `--config <path>`
  now applies env var overrides (including
  `DGP_BOOTSTRAP_PASSWORD_HASH`) on top of the file, matching the
  behaviour of implicit search-path loading. Previously the flag
  made env vars silently ignored.
- **Admission validator** rejects reserved `public-prefix:*`
  names up front.
- **Shape classifier** explicit check-by-key-presence (flat vs.
  sectioned), so typos inside a sectioned doc report section-
  scoped errors rather than "unknown variant" from a fallback
  parse.
- **Section PUT is RFC 7396 merge-patch** (post-tag regression
  fix from live-browser verification). The first cut of
  `PUT /api/admin/config/section/:name` replaced the whole
  section — a PUT with `{max_delta_ratio: 0.42}` silently reset
  `cache_size_mb`, `listen_addr`, and `log_level` to their
  compile-time defaults. Now: present keys apply in place;
  absent keys preserve the current value; explicit `null`
  reverts to the default; array fields (e.g.
  `admission.blocks`) stay atomic. Three regression tests lock
  this in.
- **`advanced.log_level` from YAML applied at startup** (post-
  tag fix). `init_tracing` previously read only from RUST_LOG
  and DGP_LOG_LEVEL env vars, silently ignoring the YAML value;
  runtime always ran at `debug` default unless env was set.
  Now: RUST_LOG > DGP_LOG_LEVEL > config.log_level > --verbose
  > default. Env-driven deployments (Docker + K8s) keep their
  semantics exactly.
- **Legacy admin URLs canonicalise in the browser bar** (post-
  tag fix). Bookmarked v0.7.x URLs like `/_/admin/users`
  resolved correctly but left the address bar on the legacy
  form, spreading the old shape through copy/paste. A
  `useEffect` in `AdminPage` now swaps in the canonical
  hierarchical URL via `navigate(..., replace=true)` without
  adding a history entry.

### Dependencies

Frontend: `monaco-editor`, `monaco-yaml`, `react-hook-form`, `zod`,
`@hookform/resolvers`, `@dnd-kit/core` + `sortable` + `utilities`
(§4.2–§4.4). Backend: `serde_yaml`, `schemars`, `ipnet`, `globset`.

### Breaking changes

None. TOML config is deprecated but still loads; field-level
`PATCH /api/admin/config` remains the stable GUI surface; every
existing integration test passes.

### Migration

Run `deltaglider_proxy config migrate deltaglider_proxy.toml
--out deltaglider_proxy.yaml`, point the server at the YAML, and
delete the TOML when ready. No config rewrites needed on the
YAML side for existing deployments — the sectioned shape is
semantically a superset of the flat shape.

## v0.7.2

### UI Polish & Usability
- **Presigned URL duration selector**: Share button is now a split button — main button generates a 7-day link, chevron dropdown offers 1 hour, 24 hours, or 7 days. Share modal displays "Expires in" label.
- **Version display**: Sidebar branding shows the proxy version (fetched from whoami, not the unauthenticated health endpoint).
- **OAuth user identity**: Sidebar shows the user's email address (from external identity) instead of the truncated access key ID. Username displayed on its own row for readability.
- **Ant Design tooltips removed globally**: CSS nuke (`display: none !important`) on `.ant-tooltip, .ant-popover` prevents all layout-shaking tooltip bugs. All 6 `<Tooltip>` usages replaced with native `title` attributes.
- **Analytics tab padding fix**: Removed double padding (AnalyticsSection had its own wrapper padding on top of the parent MetricsPage padding). Aligned card styles (borderRadius, fontSize, fontFamily, spacing) between Monitoring and Analytics tabs.

### Correctness
- **Analytics stats**: Stats endpoint now calls `list_objects` with `metadata=true`, so delta compression savings are correctly reported (was always showing 0% savings).
- **InspectorPanel crash on zip files**: Fixed React error #310 — `useState` for share duration was declared after the early return, causing hook count mismatch.
- **Whoami returns user info**: `GET /api/whoami` now resolves the logged-in user from the session cookie (name, access_key_id, is_admin). OAuth users show their email, IAM users show their name, bootstrap shows "admin".

### Security
- **Version removed from health endpoint**: `/_/health` no longer exposes `version` field. Version is only available via the authenticated `/_/api/whoami` endpoint.

### Infrastructure
- **Docker debugging tools**: `ntpstat` and `chrony` pre-installed in the runtime image for clock skew diagnosis.

## v0.7.1

### Features
- **Bulk copy/move**: Select multiple objects and copy or move them to a different bucket/prefix via a destination picker modal. Move = copy + delete source (only after all copies succeed).
- **Bulk download as ZIP**: Select multiple files and download them as a client-side ZIP (fflate). Size warning for selections >500MB.
- **Storage analytics dashboard**: New Analytics tab in Metrics page with summary cards (total storage, space saved, savings %, estimated monthly cost savings), per-bucket stacked bar chart, session savings area chart, and compression opportunity identifier.
- **Cost configuration**: Gear icon on the monthly savings card opens a preset selector (AWS S3, S3 IA, Hetzner, Backblaze, Cloudflare R2) with localStorage persistence.
- **Themed error pages**: OAuth error pages (provider not ready, auth failed, account disabled) respect the user's dark/light theme via CSS custom properties and inline localStorage/prefers-color-scheme detection.

### UI Components
- **BulkActionBar**: Toolbar with Copy, Move, ZIP, Delete buttons — replaces the inline delete button when objects are selected.
- **DestinationPickerModal**: Bucket dropdown + prefix autocomplete, preview of destination paths, move-mode deletion warning.
- **AnalyticsSection**: Summary cards, Recharts bar/area charts, compression opportunity cards.

## v0.7.0

### Features
- **OAuth/OIDC external authentication**: Login with Google (or any OIDC provider) via the admin GUI. PKCE, state parameter, nonce, JWT validation. Per-provider configuration with display names and custom branding.
- **Group mapping rules**: Map external identity claims (email domain, email glob, email regex, claim value) to IAM groups. Rules evaluated on every OAuth login; group memberships merged (not replaced).
- **Mandatory authentication**: Proxy refuses to start without authentication credentials unless `authentication = "none"` is explicitly set. Prevents accidental open-access deployments.
- **Per-bucket compression policies**: Enable/disable compression per bucket in the Backends panel. When per-bucket compression is ON but global ratio is 0, uses 0.75 default.
- **Multi-instance config sync**: ExternalAuthManager rebuilds after S3 config sync. Stale pending OAuth flows cleared on provider rebuild.

### UI
- **OAuth login buttons**: Connect page shows branded OAuth provider buttons with "credentials instead" collapsible.
- **Authentication panel**: Full OAuth provider CRUD, mapping rules with local state + Save button (not per-keystroke API calls).
- **Backends panel**: Merged Storage + Compression tabs. Per-bucket policy toggles inline with backend configuration.
- **Custom dropdowns**: `SimpleSelect` and `SimpleAutoComplete` replace broken Ant Design Select/AutoComplete popups.
- **Tab headers**: Centered, typographically consistent headers for all admin settings tabs.
- **Object table fixes**: `showSorterTooltip={false}` prevents sort header shaking. Native `title` attributes replace broken Ant tooltips.

### Security
- **Session cookie fixes**: SameSite=Lax (not Strict) for OAuth redirect compatibility. Secure flag auto-detects TLS.
- **XSS protection**: `escape_html()` on OAuth error page parameters.
- **Rate limiting on OAuth callback**: Prevents brute-force state token guessing.
- **Group membership merge**: OAuth re-login no longer wipes existing group memberships.

### Bug Fixes
- **Bucket not loading on first click**: `s3client.setBucket()` called before React state update.
- **Empty browser after login**: `s3.reconnect()` moved to useEffect (was in Promise callback before state committed).
- **Upload SignatureDoesNotMatch**: Strip leading/trailing slashes from upload destination path.
- **InternalError hiding real errors**: Error message now shows actual error, not generic text.
- **Reference.bin fallback**: GET on aliased bucket paths falls back to passthrough when reference fetch fails.

## v0.6.0

### Features
- **Multi-backend routing**: Route different buckets to different storage backends (filesystem, S3, mixed). `RoutingBackend` implements `StorageBackend` transparently — zero engine changes, shared caches/codec/locks. Configure via `[[backends]]` TOML array or Admin GUI.
- **Backends admin panel**: New "Backends" tab in Admin Settings. Add/remove named backends, test S3 connections, set default backend. Safety checks prevent deleting in-use or default backends.
- **Bucket routing UI**: Per-bucket policy cards now show Backend + Alias fields when multi-backend is active. Route virtual bucket names to specific backends with optional real-name aliasing.
- **TOML/env config hints**: Read-only settings (Limits, Security, Advanced Compression) now show copyable `TOML:` and `ENV:` examples below each field.
- **Bucket policies promoted**: Per-Bucket Compression section moved to top of Compression tab with improved UX — contextual labels, amber tint on disabled buckets, empty state explains use cases.

### Bug Fixes
- **Dropdown positioning**: Replaced Ant Design `<Select>` with `<Radio.Group>` for backend type chooser. Fixes broken dropdown positioning at non-100% browser zoom (known `@rc-component/trigger` bug).
- **list_buckets_with_dates**: Routed virtual buckets no longer mask real creation dates with `now()`. Backends are queried first; route names added only if not already found.
- **Config validation**: `default_backend` is now validated against the `backends` list at load time. Invalid references are cleared with a warning. Bucket policy backend references are also validated.
- **S3 credential validation**: `POST /api/admin/backends` now validates credentials upfront (400) instead of failing at engine rebuild (500).
- **Taint detection**: `compute_tainted_fields` now compares `backends` and `default_backend` between runtime and disk config.

### Code Quality
- **DRY**: `BackendInfoResponse::from()` impl replaces copy-pasted conversion in two files. `rebuild_engine` made `pub(super)` and shared across config.rs and backends.rs. `DEFAULT_CONFIG_FILENAME` constant replaces 6 magic strings.
- **Dead code**: Removed inline save block from backendTab (uses shared `saveSection`). `embeddedTab` prop made required.
- **Replay window**: Hoisted duplicate `DGP_REPLAY_WINDOW_SECS` env parse to single variable.

## v0.5.11

### Features
- **Per-bucket compression**: Configure compression enable/disable and max delta ratio per bucket via TOML (`[buckets.<name>]`), admin API, or GUI. Unconfigured buckets inherit global defaults.
- **Bucket Policies GUI**: New "Bucket Policies" section in Compression tab — add, remove, edit per-bucket overrides with live save.

### Security
- **COPY source path traversal**: Reject `..` in `x-amz-copy-source` bucket and key (filesystem backend).

### Bug Fixes
- **Bucket policy hot-reload**: Fixed case normalization mismatch (config stored original case, engine expected lowercase). Added rollback on engine rebuild failure.

## v0.5.10

### UI & Documentation
- **Path-based routing**: Clean URLs (`/_/browse`, `/_/admin/users`, `/_/docs/configuration`) replace hash routing. Deep-linking to doc pages with heading anchors. Old hash bookmarks auto-redirect.
- **Embedded docs**: Full-text search (minisearch + Cmd+K), Mermaid diagram rendering with getBBox viewBox fix, Lightbox for images, landing page with screenshots and feature cards.
- **Admin GUI**: All 39 settings surfaced across 5 tabs (Backend, Compression, Limits, Security, Logging). Theme toggle in Admin/Docs header.
- **Design system**: 16 new CSS color variables for dark/light themes. Responsive breakpoints (grids collapse on mobile, panels hide).

### Correctness
- **SettingsPage**: handleSave wrapped in try-catch (prevents stuck save button on network error).
- **Multipart**: complete() no longer removes upload before store() succeeds (prevents data loss on transient failure).
- **SigV4**: Credential scope format validation in both presigned and header auth paths.
- **ListObjectsV2**: max-keys=0 returns InvalidArgument per S3 spec.
- **DocsPage**: Fixed stale useCallback dependency in handleLinkClick.

### Infrastructure
- **build.rs**: `rerun-if-changed` for dist/ directory (no more stale embedded UI assets).
- **Dead code**: Removed ApiDocsPage, BrowserConnectionCard, dead hash routes (~400 lines).
- **DRY**: FullScreenHeader shared component, FULLSCREEN_VIEWS set, dedup-by-key unified.

## v0.5.9

### Bug Fixes
- **SigV4 replay**: Fixed false positives — presigned URLs and idempotent methods (GET/HEAD) skip replay detection. Replay window reduced from 300s to 2s.
- **Logging**: SigV4 mismatch logs method, path, scope, signature prefixes. Clock skew logs direction.
- **Config DB**: Added PRAGMA busy_timeout=5000ms on open and reopen.

## v0.5.4

### Security & Hardening

- **Per-request timeout**: Added `tower_http::timeout::TimeoutLayer` returning HTTP 504 Gateway Timeout after 300s (configurable via `DGP_REQUEST_TIMEOUT_SECS`). Prevents slow clients from holding concurrency slots forever.
- **Replay cache cap**: Replay cache capped at 500K entries. If exceeded (flood attack), cache is cleared with a `SECURITY |` warning.
- **Recursive delete IAM enforcement**: Server-side recursive prefix delete (`DELETE /bucket/prefix/`) now checks per-object IAM permissions. Previously bypassed individual Deny rules.
- **Bootstrap hash format validation**: Rejects malformed bcrypt hashes at startup instead of failing silently on first auth attempt.

### Features

- **Server-side recursive delete**: `DELETE /bucket/prefix/` (trailing slash) deletes all objects under the prefix. Per-object IAM checks enforced. Filesystem backend uses native `remove_dir_all`.
- **S3 batch delete**: Batch delete (`POST /?delete`) uses `DeleteObjects` API instead of per-file DELETE for ~10x fewer API calls.
- **Base64 bootstrap password hash**: `DGP_BOOTSTRAP_PASSWORD_HASH` accepts base64-encoded bcrypt hashes to avoid `$` escaping issues in Docker/env vars. Auto-detected format.
- **Config DB resilience**: If the encrypted config DB can't be opened (wrong password, corruption), creates a fresh database instead of crashing.
- **`config_sync_bucket` in TOML**: Config DB S3 sync bucket now configurable via TOML (was env-only).

### UI

- **Favicon**: Teal chain-link icon on dark background.
- **Reduced polling**: Browser file listing polls every 30s instead of every second.

### Defaults

- **`max_delta_ratio`**: Default raised from 0.5 to 0.75 (more files stored as deltas, better space savings for typical workloads).

### Code Quality

- Removed dead `http_put` test helper from storage resilience tests.

## v0.5.3

### Performance

- **Parallel delta reconstruction**: Reference and delta fetched concurrently via `tokio::join!` instead of sequentially. Saves ~100ms per delta GET on S3 backends.
- **Parallel metadata HEAD calls**: `resolve_object_metadata` fetches delta and passthrough metadata concurrently.
- **Legacy migration off GET path**: `migrate_legacy_reference_object_if_needed` no longer runs during GET (was adding 60+ seconds of xdelta3 encoding). Available via batch migration endpoint instead.

### Correctness

- **PATHOLOGICAL warnings**: Delta and reference files missing DG metadata now log prominent warnings instead of silently falling back.
- **`dg-ref-key` → `dg-ref-path` rename**: Reference paths stored as relative paths for portable deltaspaces. Legacy `dg-ref-key` read with automatic fallback.

### Testing

- **Metadata validation tests**: 7 new tests for missing, corrupt, partial, and wrong metadata scenarios.

### UI

- **Connect page simplification**: Shows only relevant fields per auth mode (bootstrap password OR S3 credentials, not both). Removed endpoint URL field (derived from window location).

## v0.5.2

### Correctness (Critical)

- **Fix GET on rclone-copied delta files**: `retrieve_stream` used `obj_key.filename` instead of `metadata.original_name` for storage lookups, causing 404 on files whose S3 key had a `.delta` suffix. This bug was not caught by 222 tests because they all follow the clean PUT→GET path.

### Testing

- **Storage resilience tests**: 6 new adversarial tests that would have caught the above bug:
  - Triangle invariant (LIST→HEAD→GET must all succeed for every key)
  - HEAD/GET content-length consistency
  - SHA256 roundtrip verification across all storage strategies
  - Unmanaged file triangle invariant (directly placed files)
  - External delete → 404 (not stale cached data)
  - LIST never exposes `.delta` suffix or `reference.bin`

### Security

- **Session cookie hardening**: Secure, HttpOnly, SameSite=Strict attributes.
- **Remove secrets from whoami**: `/whoami` endpoint no longer exposes secret access keys.
- **Cleanup `.bak` files**: Removed leftover backup files from refactoring.

## v0.5.1

### Security Fixes (Post-Release Audit)

- **Deny condition bypass**: Fixed condition evaluation that could skip Deny rules under certain group membership combinations.
- **Group `member_ids` persistence**: Group member lists were not persisted correctly to SQLCipher DB.
- **`evaluate_iam` alternate path**: Fixed edge case where IAM evaluation took a non-standard code path.
- **Session storage**: Server-side session storage for S3 credentials (no longer stored client-side).
- **`env_clear()` on subprocess**: xdelta3 subprocess environment cleared to prevent credential leaks.
- **`DGP_TRUST_PROXY_HEADERS`**: Default changed to `true` for reverse proxy deployments.

### Testing

- **Auth integration tests**: SigV4 signature verification, presigned URLs, clock skew rejection, IAM lifecycle.
- **IAM persona tests**: 23 tests for groups, ListBuckets filtering, prefix scoping, conditions.

### Infrastructure

- **Docker retry**: `apt-get` retries on network blips (`Acquire::Retries=3`).
- **Startup refactor**: Extracted `startup.rs` from `main.rs`, split `engine.rs` and `config_db.rs` into sub-modules.

## v0.5.0

### IAM Policy Conditions (iam-rs)

- **Full AWS IAM condition support**: Integrated `iam-rs` crate for standards-compliant policy evaluation with all AWS condition operators (StringEquals, StringLike, IpAddress, NumericLessThan, etc.).
- **`s3:prefix` condition**: Deny LIST requests based on the prefix query parameter. Example: `{"StringLike": {"s3:prefix": ".*"}}` blocks listing dotfiles.
- **`aws:SourceIp` condition**: Restrict operations to specific IP ranges. Example: `{"IpAddress": {"aws:SourceIp": "10.0.0.0/8"}}`.
- **DB schema v4**: New `conditions_json` column on permissions and group_permissions tables. Backward compatible — existing permissions work unchanged.
- **Permission validation**: Effect normalization (case-insensitive), max 100 rules per user/group, resource pattern validation (trailing wildcard only), `$`-prefix names blocked.
- **Frontend conditions UI**: Collapsible conditions section per permission rule with prefix and IP restriction inputs.

### IAM Module Refactor

- **Split `iam.rs` into module**: `iam/types.rs`, `iam/permissions.rs`, `iam/middleware.rs`, `iam/keygen.rs`, `iam/mod.rs`. Pure permission evaluation logic separated from framework-specific middleware.
- **Centralized permission authority**: All permission checks go through `AuthenticatedUser.can()`, `.can_with_context()`, `.can_see_bucket()`, `.is_admin()`.
- **Legacy admin as AuthenticatedUser**: Bootstrap credentials now create a `$bootstrap` AuthenticatedUser with wildcard permissions instead of bypassing authorization entirely.
- **Groups loaded on startup**: Previously groups were only loaded on first IAM mutation.
- **ListBuckets per-user filtering**: Users see only buckets they have permissions on.
- **IAM backup/restore**: Export/import all users, groups, permissions, and credentials as JSON via `/_/api/admin/backup`.

### Security Fixes

- **Batch delete per-key authorization**: Previously the middleware only checked delete permission at bucket level; now each key in a batch delete is individually authorized.
- **Progressive auth delay**: Failed auth attempts trigger exponential backoff (100ms→5s), making brute force expensive before lockout.
- **Attack detection logging**: `SECURITY |` log events for brute force detection, lockout, and repeated failures with IP and attempt count.
- **Condition parse fail-closed**: Malformed conditions produce an empty policy (deny-all) instead of stripping conditions (fail-open).
- **Error XML escaping**: Error `<Message>` now XML-escaped to prevent malformed responses.
- **Bucket names with dots**: S3-compliant validation now accepts dots in bucket names.
- **is_admin strict check**: Uses `== "Allow"` instead of `!= "Deny"`.

### Performance

- **Range passthrough**: Range requests on passthrough objects pass the Range header through to upstream S3 (or seek on filesystem) instead of buffering the entire file. A 1KB range on a 100MB file reads only 1KB from storage.
- **Request concurrency limit**: `tower::limit::ConcurrencyLimitLayer` with configurable max (default 1024, `DGP_MAX_CONCURRENT_REQUESTS`).
- **Write-before-delete**: Storage strategy transitions (delta↔passthrough) now write the new variant before deleting the old one, preventing transient 404s on concurrent GETs.
- **Prefix lock cleanup**: `cleanup_prefix_locks()` runs on every lock acquisition instead of only on delete.
- **Interleave-and-paginate dedup**: Shared function for the interleave/sort/paginate pattern used by engine, S3 backend, and filesystem backend.

### Unified Audit Logging

- **`src/audit.rs`**: Single audit module with `sanitize()`, `extract_client_info()`, and `audit_log()`. Eliminates duplicated sanitization and IP extraction across handlers and admin API.
- **Session TTL decoupled**: `SessionStore::ttl()` method replaces re-parsing `DGP_SESSION_TTL_HOURS` in the cookie formatter.

### Frontend

- **Conditions UI**: Permission editor supports prefix restriction and IP restriction inputs with collapsible conditions panel per rule.
- **IAM backup buttons**: Export/Import buttons in admin sidebar for JSON backup/restore.
- **Log level radio buttons**: Replaced broken Select dropdown with Radio.Group.
- **Polling fix**: Users/Groups panels load once on mount instead of re-polling on every render.
- **Deduplicated formatters**: Unified byte formatters, extracted CredentialsBanner and InspectorSection components.

### Tests

- **222 tests**: 180 unit + 42 integration (23 new persona tests covering groups, ListBuckets filtering, prefix scoping, cross-user isolation, multipart, content verification, deny-from-groups, IAM conditions).
- **iam-rs condition tests**: Unit tests for prefix deny with StringLike, IP deny with IpAddress.

### Metadata Cache

- **In-memory metadata cache**: New moka-based cache (`MetadataCache` in `metadata_cache.rs`) eliminates redundant HEAD calls for object metadata. 50 MB default budget (~125K–150K entries), 10-minute TTL. Populated on PUT, HEAD, and LIST+metadata=true. Consulted on HEAD, GET, and LIST (including for file_size correction on delta-compressed objects). Invalidated on DELETE and prefix delete. Configurable via `DGP_METADATA_CACHE_MB` env var or `metadata_cache_mb` TOML setting.

### Security Hardening

#### Tier 1 — Authentication & Session Security
- **Rate limiting**: Per-IP token bucket rate limiter on auth endpoints — 5 attempts per 15-minute window, 30-minute lockout after exhaustion. Prevents brute-force attacks on admin login.
- **Session IP binding**: Admin sessions are bound to the originating IP address. Requests from a different IP are rejected even with a valid session token.
- **Session concurrency cap**: Maximum 10 concurrent admin sessions. Oldest session evicted when the limit is reached.
- **Configurable session TTL**: Default reduced from 24h to 4h. Override with `DGP_SESSION_TTL_HOURS`.
- **Password quality enforcement**: Min 12 chars, max 128 chars, common password blocklist. Validated on both admin API and CLI password set flows.
- **SigV4 replay detection**: Duplicate signatures within a 5-second window are rejected to prevent request replay attacks.
- **Presigned URL max expiry**: Capped at 7 days (604,800 seconds), matching AWS S3.
- **Configurable clock skew**: `DGP_CLOCK_SKEW_SECONDS` (default 300s) controls SigV4 timestamp tolerance.

#### Tier 2 — Response Hardening & Anti-Fingerprinting
- **Security response headers**: All responses include `X-Content-Type-Options: nosniff` and `X-Frame-Options: DENY`. HSTS header added when TLS is enabled.
- **Anti-fingerprinting**: Debug/fingerprinting headers (`Server`, `x-amz-storage-type`, `x-deltaglider-cache`) suppressed by default. Enable with `DGP_DEBUG_HEADERS=true`.
- **Bootstrap password TTY safety**: Auto-generated bootstrap password displayed in plaintext only when stderr is a TTY. Hidden in container/CI/piped output to prevent credential leaks in log aggregators.
- **Multipart upload limits**: Concurrent multipart uploads capped at 100 (configurable via `DGP_MAX_MULTIPART_UPLOADS`) to prevent resource exhaustion.

### Usage Scanner

- **Background prefix size scanner**: `/_/api/admin/usage` endpoint computes prefix sizes asynchronously with 5-minute cached results, 1,000-entry LRU cache, and 100K-object scan cap per prefix.

## v0.4.0

### Single-Port Architecture

- **UI served at `/_/`**: The embedded admin UI and all admin APIs are now served under `/_/` on the same port as the S3 API. No more separate port (was port+1). The `/_/` prefix is safe because `_` is not a valid S3 bucket name character. Health, stats, and metrics endpoints are available at both root (`/health`) and under `/_/` (`/_/health`).

### IAM & Authentication

- **Bootstrap password**: Renamed from "admin password". A single infrastructure secret that encrypts the SQLCipher config DB, signs admin session cookies, and gates admin GUI access in bootstrap mode. Auto-generated on first run. Backward-compatible aliases (`DGP_ADMIN_PASSWORD_HASH`, `--set-admin-password`) still work.
- **Multi-user IAM (ABAC)**: Per-user credentials stored in encrypted SQLCipher database (`deltaglider_config.db`). Each user has access key, secret key, and permission rules with actions (`read`, `write`, `delete`, `list`, `admin`, `*`) and resource patterns (`bucket/*`). Admin = wildcard actions AND wildcard resources.
- **IAM mode auto-activation**: When the first IAM user is created, the proxy switches from bootstrap mode to IAM mode. Bootstrap credentials are migrated as "legacy-admin" user. Admin GUI access becomes permission-based (no password needed for IAM admins).
- **Admin API**: `/_/api/admin/users` CRUD, `/_/api/admin/users/:id/rotate-keys`, `/_/whoami`, `/_/api/admin/login-as` for IAM user impersonation.

### S3 API Compatibility

- **Range requests**: `Range` header support with 206 Partial Content responses, `Accept-Ranges: bytes` header on all object responses.
- **Conditional headers**: `If-Match` / `If-Unmodified-Since` (412 Precondition Failed), `If-None-Match` / `If-Modified-Since` (304 Not Modified).
- **Content-MD5 validation**: Validates `Content-MD5` header on PUT and UploadPart, rejects with 400 on mismatch.
- **Copy metadata directive**: `x-amz-metadata-directive: COPY` (default) or `REPLACE` on CopyObject.
- **ACL stubs**: GET/PUT `?acl` accepted and ignored for SDK compatibility.
- **Response header overrides**: `response-content-type`, `response-content-disposition`, `response-content-encoding`, `response-content-language`, `response-expires` query parameters on GET.
- **Per-request UUIDs**: `x-amz-request-id` header with unique UUID on every response.
- **Bucket naming validation**: Extracted `ValidatedBucket` and `ValidatedPath` extractors for automatic S3 path validation.
- **ListObjectsV2 improvements**: `start-after` parameter, `encoding-type` passthrough, `fetch-owner` support, base64 continuation tokens, max-keys capped at 1000.
- **Real creation dates**: `ListBuckets` returns actual bucket creation timestamps.

### Performance

- **Lite LIST optimization**: LIST operations no longer issue per-object HEAD calls. Sizes shown are stored (compressed) sizes. ~8x faster for large listings.
- **FS delimiter optimization**: `list_objects_delegated()` for filesystem backend uses a single `read_dir` at the prefix directory instead of a recursive walk when a delimiter is specified. Dramatically faster for buckets with many prefixes.

### Security

- **OsRng for tokens**: Session tokens and IAM access keys use `OsRng` (cryptographically secure) instead of `thread_rng`.
- **DB rekey verification**: Bootstrap password changes verify the new key can open the database before committing.
- **Proper transactions**: IAM user creation uses database transactions for atomicity.

### Code Quality

- **`S3Op` enum** (`storage/s3.rs`): Operation context for S3 error classification, replacing string-based operation names.
- **Session cookie helpers** (`session.rs`): Extracted session store into its own module with `OsRng` token generation.
- **`env_parse()` DRY** (`config.rs`): Extracted environment variable parsing boilerplate into reusable helpers.
- **Dead code cleanup**: Removed `AdminGate`, unused `#/settings` route, dead `UsersTab` and `UserModal` components.

### UI Features

- **File preview**: Double-click on any previewable file (text, images) to view inline via the inspector panel. Tooltip indicates previewable files.
- **Show/hide system files**: Toggle to show or hide DeltaGlider internal files (`.dg/` directory contents) in the object browser.
- **Folder size computation**: Folder sizes computed and displayed in the object table.
- **Delete user confirmation**: User deletion requires `window.confirm` dialog.
- **Full-screen admin overlay**: Admin settings now use a full-screen overlay with master-detail layout for user management.
- **Interactive API reference**: New `#/docs` page with interactive API documentation.
- **Key rotation safety**: Prevents self-lockout on key rotation; changing only the secret key no longer regenerates the access key.
- **Credentials display**: After creating a user, shows only the credentials with a dismissible banner before returning to the user list.

## v0.3.0

### S3-Compatible Endpoint Support

- **Disabled automatic request/response checksums**: AWS SDK for Rust (like boto3 1.36+) adds CRC32/CRC64 checksum headers by default. S3-compatible stores (Hetzner Object Storage, Backblaze B2, some MinIO configs) reject these with BadRequest. Now sets both `request_checksum_calculation` and `response_checksum_validation` to `WhenRequired`. (Port of Python DeltaGlider [6.1.1] fix.)
- **Retry with exponential backoff on PUT**: Hetzner returns transient 400 BadRequest errors (~1-2% of requests) with `connection: close` and no request-id. PUT operations now retry on 400 and 503 with 100/200/400ms backoff (3 retries). Also retries on network/timeout errors.
- **Verbose S3 error logging**: Every S3 error now logs operation, bucket, HTTP status code, `x-amz-request-id`, and full error details for production debugging.

### Unmanaged Object Support (Fixes #3, #4)

Objects that exist on the backend storage but were never stored through the proxy (no DeltaGlider metadata) are now fully accessible:

- **S3 backend**: HEAD, GET, and LIST now return fallback metadata from the S3 HEAD response (size, ETag, Last-Modified) instead of 404
- **Filesystem backend**: HEAD, GET, and LIST now return fallback metadata from filesystem stats (size, mtime) instead of 404
- **HEAD/GET consistency**: Both operations return metadata from the same source, ensuring consistent Content-Length and ETag
- **Delta and reference files**: Fallback metadata also works for delta/reference files without metadata (xattr or S3 headers)
- **Corrupt metadata recovery**: S3 objects with partial/corrupt DG headers now fall back to passthrough instead of hard-failing

### Error Handling Hardening

- **Error discrimination**: Replaced blanket `.ok()` and `map_err(|_| NotFound)` patterns with explicit error matching throughout the engine. `NotFound` → expected (object doesn't exist), `Io` → warn + retry path (concurrent access), other errors → propagate as 500
- **ENOENT classification**: `io_to_storage_error()` now maps file-not-found I/O errors to `StorageError::NotFound` instead of `StorageError::Io`, preventing false 500s for missing files
- **Filesystem xattr errors**: Only fall back to filesystem stats on `NotFound`; permission denied and other I/O errors are now propagated instead of silently swallowed
- **Reference cache errors**: `get_reference_cached()` now discriminates `NotFound` (→ MissingReference) from other storage errors (→ Storage)

### Security

- **SigV4 clock skew validation**: Regular (non-presigned) SigV4 requests now enforce a 15-minute clock skew window, matching AWS S3 behavior. Prevents replay attacks with arbitrarily old timestamps. Returns new `RequestTimeTooSkewed` error (403).
- **Reserved filename validation**: PUT requests for `reference.bin` and `*.delta` keys are rejected with 400 to prevent collision with internal storage files

### Reliability

- **Codec subprocess timeout**: xdelta3 subprocess now has a 5-minute timeout via `try_wait` polling loop. Kills hung processes and returns an error instead of blocking indefinitely.
- **Copy object size check**: `copy_object` now verifies actual data size after retrieval, catching cases where fallback metadata reports `file_size=0` that would bypass the pre-copy size check
- **S3 metadata size validation**: Rejects PUT if DeltaGlider metadata headers exceed S3's 2KB limit, instead of letting the upstream S3 return an opaque 400
- **Config validation**: Warns on `max_delta_ratio` outside [0.0, 1.0] and `max_object_size=0` at startup
- **Cache invalidation ordering**: Reference is now deleted from storage BEFORE cache invalidation, preventing concurrent GET from re-caching a stale reference between invalidation and deletion. Fixed in 3 code paths (passthrough fallback, deltaspace cleanup, legacy migration).

### DRY Cleanup

- **`FileMetadata::fallback()`**: New constructor consolidates 4 duplicate fallback metadata construction sites across S3 and filesystem backends
- **`Engine::validated_key()`**: Extracts the 5x repeated `ObjectKey::parse + validate_object + deltaspace_id` pattern
- **`try_unmanaged_passthrough()`**: Extracted 60-line nested match block from `retrieve_stream()` into a focused helper with flat control flow

### Testing

- 26 new tests (244 total, up from 218): unmanaged object operations, HEAD/GET metadata consistency, reserved filename rejection, copy with unmanaged sources, error discrimination (`io_to_storage_error` unit tests), delta byte-level round-trip integrity, multipart ETag format, user metadata round-trip, external file deletion → 404

### Infrastructure

- Docker build: native ARM64 on Blacksmith runners (no QEMU), cargo-chef for dep caching — ~5x faster builds
- RustSec: updated deps to fix 6 advisories in aws-lc-sys and rustls-webpki

## v0.2.0

### Cache Health Observability

Four layers of defense against silent cache degradation:

- **Startup warnings**: `[cache]` log prefix warns when cache is disabled (0 MB) or undersized (<1024 MB)
- **Periodic monitor**: Every 60s, warns on >90% utilization or >50% miss rate
- **Prometheus metrics**: `cache_max_bytes`, `cache_utilization_ratio`, `cache_miss_rate_ratio` — computed on scrape from existing atomic counters
- **Response header**: `x-deltaglider-cache: hit|miss` on delta-reconstructed GETs
- **Health endpoint**: `/health` now includes `cache_size_bytes`, `cache_max_bytes`, `cache_entries`, `cache_utilization_pct`

### Proxy Dashboard

Full Prometheus metrics dashboard in the built-in React UI (`#/metrics`):

- Top KPIs: uptime, peak memory, total requests, storage savings %
- Cache section: utilization gauge, hit rate with color coding, live hits vs misses chart
- Delta compression: encode/decode latency, compression ratio distribution, storage decisions
- HTTP traffic: operation breakdown (bar + donut chart), latency distribution, status codes, live request rate
- Authentication: success/failure counts with failure reason breakdown
- Auto-refresh every 5s, storage stats every 60s

### Correctness Fixes (11 bugs)

- **Codec stderr deadlock**: xdelta3 stderr was piped but only drained after stdout. If xdelta3 writes >64KB to stderr, stdout reader blocks forever. Now drains all 3 pipes concurrently.
- **Filesystem metadata-data split-brain**: Crash between `atomic_write` and `xattr_meta::write_metadata` left files without metadata. Now writes xattr to temp file before rename — atomic visibility.
- **Auth exemption path normalization**: `/health/` (trailing slash) was not matched by the exact-string exemption. Now strips trailing slashes.
- **SigV4 presigned URL case-sensitivity**: `x-amz-signature` (lowercase) was not excluded from canonical query string. Now uses case-insensitive comparison.
- **Stats cache thundering herd**: Lock released before `compute_stats`, so N concurrent requests all scanned storage. Now holds `tokio::sync::Mutex` across the async compute.
- **Multipart double-completion race**: Two concurrent `CompleteMultipartUpload` calls both read parts under read lock, both stored data. Now takes ownership under write lock atomically.
- **Multipart write lock starvation**: Assembly of large uploads held write lock during memcpy of all parts. Now removes upload from map (fast), releases lock, then assembles.
- **AWS chunked truncated payload**: Decoded length mismatch with `x-amz-decoded-content-length` was logged but data stored anyway. Now rejects with 400.
- **Admin config rollback**: Backend config was committed before engine swap. If `DynEngine::new()` failed, config showed new backend but engine was old. Now rolls back on failure.
- **S3 403 misclassification**: All 403 errors mapped to `BucketNotFound`. Now only maps for bucket-level operations; object-level 403 is reported as S3 error.
- **list_objects max_keys=0**: Produced `is_truncated=true` with no continuation token. Now clamps to >= 1.

### DRY & Code Quality

- **`StoreContext` parameter object**: Eliminated 3 `#[allow(clippy::too_many_arguments)]` suppressions from `encode_and_store`, `store_passthrough`, `set_reference_baseline`
- **`with_metrics()` helper**: Collapsed 8 inline `if let Some(m) = &self.metrics` blocks to one-liners
- **`try_acquire_codec()`**: Extracted codec semaphore acquisition with consistent error message
- **`cache_key()`**: Extracted `format!("{}/{}", bucket, deltaspace_id)` used 5 times
- **`delete_delta_idempotent()` / `delete_passthrough_idempotent()`**: Extracted 5 verbose `delete_ignoring_not_found` call sites
- **`paginate_sorted()`**: Extracted duplicated pagination logic from `list_objects`
- **`pipe_stdin_stdout_stderr()`**: Extracted duplicated codec pipe coordination from encode/decode
- **`object_url()`**: Extracted test helper URL construction
- **`parse_env()` / `parse_env_opt()`**: Extracted config env var parsing boilerplate
- **`header_value()`**: Renamed from cryptic `hval()`
- **`_guard`**: Renamed from misleading `_lock` (the Drop impl is load-bearing)
- Trimmed verbose `PERF:` archaeology comments — kept constraints, removed history
- Removed `Option<Arc<Metrics>>` from `AppState` — metrics are always present, eliminated branch per request
- Replaced `format!("%{:02X}")` with `write!()` in SigV4 URI encoding — no heap allocation per encoded byte

### Infrastructure

- `/stats` endpoint: 10s server-side cache, capped at 1,000 objects with `truncated` indicator
- `/health`, `/stats`, `/metrics` exempted from SigV4 authentication
- Demo server exposes `/health`, `/stats`, `/metrics` alongside admin API
- `prefixed_key()` helper in S3 backend eliminates 3x prefix if/else duplication

## v0.1.9

Initial public release with S3-compatible proxy, delta compression, filesystem and S3 backends, SigV4 authentication, multipart uploads, embedded React UI, and Prometheus metrics.
