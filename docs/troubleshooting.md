# Troubleshooting

## Drift is reserving space before a download

Drift uses a sparse partial file on supported volumes. The file can appear to be the final size before the data arrives. Use the progress display to check the bytes received. On volumes without sparse support, Drift shows a notice and reserves space in 1 MiB steps. You can pause and resume during this step. If free space is known and cannot accommodate the remaining reservation, free enough room for the full file.

## A transfer stopped with a disk warning

Check free space and the user's storage quota on the download volume and on the volume containing the Drift profile. Leave the app open. It checks for at least 16 MiB of free space on each affected destination every 30 seconds. A large download can need considerably more. Free enough space for the remaining bytes before resuming. Manually paused jobs stay paused.

## A file downloads again from the beginning

The server may have changed the file, removed range support, or returned an invalid range. Without a usable validator, an old partial file may be unsafe to reuse. Keep a copy of important partial data before cancelling or removing a job.

## A signed link expired

Pause the job, obtain a fresh link from the original publisher and right-click the filename. Choose **Refresh address** and paste the new link. Drift asks the server for the first byte and checks the response against the saved file size and validator. The replacement must use the same origin and path. Only the query may change.

After verification, select **Resume / Retry**. If Drift cannot verify the file, it keeps the old address. Start a new job for a different file, a redirected address, or a transfer that never established a resumable identity. Do not paste signed links into a support request.

## The checksum does not match

Do not open the file. Check the publisher's digest against the exact release, file name and architecture. Verify that mirrors serve the same bytes. Keep the staging directory until you choose whether to retry. If several unrelated files fail checks, pause the queue and check storage health.

## The queue will not open

Close other instances and wait for foreground transfers to finish. Check the profile's permissions and free space. A lock file may remain after an exit. Its presence alone does not indicate that the queue is busy. Never delete a lock file to force a second writer.

With Drift closed, copy the complete profile and relevant partial directories to private storage. Keep the database, journal files and migration backup together. Work on a copy when investigating an upgrade. Restore a matching application and profile backup together if the previous version cannot read the new schema.

## A browser download stayed in the browser

Check whether capture is enabled, the browser is in private mode or an exclusion applies. Verify that the browser can access the native host. Restart the browser after reinstalling registrations. Managed browsers may restrict extension installation. See [browser setup](browser.md).

## A scheduled start did not run

Check the time zone, late-start window and enabled state with `drift automation list`. Keep the desktop open for automatic scheduling. A missing local time at a daylight-saving change is skipped. A repeated time runs once.

## What to include in a support request

Record the Drift version, operating system, installation method and a short sequence of reproducible steps. Describe the expected and observed result. Use a public test URL or a synthetic example. Omit session links, usernames, credentials, browser data, private filenames and queue files. Review [local diagnostics](privacy.md) before sharing any file.
