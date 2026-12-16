# How to restore an encrypted bucket under another name

This guide shows you how to read the objects of an encrypted bucket after you copied or restored their files under a different bucket name. The proxy binds each encrypted object to the name of its bucket, so a bucket with a new name refuses these objects until you list the old name in `previous_locations`. A re-encrypt job then seals the objects for the new name, and you remove the entry.

The example restores the files of `db-archive` as the bucket `releases` on the backend `hetzner-fsn1`. The files were copied below the same folder names, with the same object names and the same metadata. Only the bucket name changed. The key of `db-archive` is still in your secrets manager.

**What the proxy checks.** Each object holds a seal that covers its metadata and its body. The seal names the bucket, the folder and the object name of the place where the proxy wrote the object. A copy to another name breaks this binding on purpose: a writer on the backend cannot move an object to another place and have the proxy accept it. `previous_locations` is the one place where you widen the rule, and it widens it only for bucket names that you list.

**The risk that stays while the entry exists.** A writer who can write to the backend can put any object that the proxy ever sealed for the old bucket at the same folder and name in the new bucket, and the proxy reads it. For this reason the entry is meant to live only until the re-encrypt job ends. Remove it at the end of this guide.

## 1. Give the new bucket the key of the old bucket

The files in the new bucket are encrypted with the key of `db-archive`, so `releases` needs that key. Follow [How to encrypt one bucket on a shared backend](encrypt-one-bucket-on-a-shared-backend.md) and select **Paste a key** in step 4. Paste the key of `db-archive` and give it the key id that it had.

Until you finish step 2, reads of the restored objects fail with `500 InternalError`. The log names the bucket and the object, and says that the sealed metadata failed authentication.

## 2. List the old bucket name

In the admin UI:

1. In the sidebar, open **Storage → Buckets** (`/_/admin/storage/buckets`).
2. Click the `releases` row to open it.
3. In the **Encryption** group, click **Previous bucket names**.
4. Click **Add an old bucket name**, and type `db-archive`. The editor accepts up to 4 names. Each name must be a valid bucket name, and it must not be a bucket of this config.
5. Click **Review & apply**, check the diff, and then click **Apply and Persist**.

The bucket row shows an amber chip, **Also reads objects sealed for: db-archive**, while the entry exists.

The same change in YAML ([why the UI and the file hold the same configuration](../explanation/two-ways-to-configure.md)):

```yaml
# validate
storage:
  backends:
    - name: hetzner-fsn1
      type: filesystem
      path: /var/lib/deltaglider/data
  buckets:
    releases:
      backend: hetzner-fsn1
      encryption:
        mode: aes256-gcm-proxy
        key: ${env:RELEASES_ENCRYPTION_KEY}
        key_id: db-archive-2026
        previous_locations:
          - db-archive
```

The proxy refuses the entry in these cases, and the apply answers with the reason:

- The block of a backend holds it. Only the block of one bucket takes it.
- The mode is not `aes256-gcm-proxy`.
- A name is the name of a bucket of this config, or the name of the real bucket behind one. A live bucket in the list would let a writer on the backend copy its objects into `releases`.
- A name is the bucket itself, a name twice, an invalid bucket name, or more than 4 names.
- Another bucket lists the same name.

The old bucket can still exist on the backend while the entry exists. The apply only warns about it, and the proxy reads its objects as before. The proxy refuses every write to a bucket whose name an entry lists: `PutObject`, `CopyObject`, each step of a multipart upload, a browser form upload and `CreateBucket`. It refuses them with `409 InvalidBucketState`, which clients do not retry, and a multipart upload is refused at its start. `CreateBucket` answers `409 BucketAlreadyExists`. The refusal holds in this proxy on every backend that has a proxy key, and it also holds after a restart. It is a setting of each proxy: before you start the restore, give the same `previous_locations` entry to every proxy that holds a key from the keyring of this backend, such as each peer of a high-availability group, and keep it there until you remove the entry. Stop all writes to the old bucket on the old deployment. A replication rule or a lifecycle rule that writes into the name is refused when the config loads. A job that writes into the name fails with the same text instead of waiting, and a move never deletes a source because the old bucket holds an identical copy. Reads and deletes still work, so keep the old bucket until you have verified the copy.

## 3. Seal the objects for the new name

Reads, HEAD requests, range requests and listings work now. The proxy opens each object at the new name first. When that fails, it opens the object at each listed name, with the same folder and object name. It never writes at an old name: a new object, a copy and a rewrite are all sealed for `releases`.

To move the old objects to the new name:

1. In **Storage → Buckets**, open the `releases` row and click **Re-encrypt existing objects**. Confirm the dialog.
2. In the sidebar, open **Storage → Jobs** (`/_/admin/jobs`) and open the run of the job.
3. When the job ends, the row **Sealed for this bucket name** shows how many objects the job moved. Check that the run has no failures.

The same job through the admin API:

```bash
curl -b cookies -X POST https://s3.acme.example/_/api/admin/jobs \
  -H 'content-type: application/json' \
  -d '{"kind": "reencrypt", "params": {"buckets": ["releases"]}}'
```

The job rewrites every object that it opened at an old name, and it counts them in `objects_relocated`. An object that the job already sealed for `releases` is not rewritten, so a second job reports `objects_relocated: 0`. The metric `deltaglider_encryption_previous_location_reads_total{bucket}` counts the reads that needed an old name. It stops growing when no client reads an object that is still sealed for the old name.

## 4. Remove the entry

When the job ended with no failure, open the **Encryption** group again, click **Previous bucket names**, remove `db-archive`, and apply. In YAML, delete the `previous_locations` list.

## Verify

1. Read an object through the proxy:

   ```bash
   aws --endpoint-url https://s3.acme.example s3 cp s3://releases/app-2.1.0.tar -
   ```

   The command prints the object. Before step 2, it fails with a server error.
2. Check the last run of the re-encrypt job:

   ```bash
   curl -b cookies https://s3.acme.example/_/api/admin/jobs/maintenance:<id>/runs | jq '.runs[0] | {objects_relocated, errors}'
   ```

   `objects_relocated` is the number of objects that were sealed for the old name, and `errors` is `0`.
3. After step 4, repeat the read of step 1. It still works, because every object is sealed for `releases` now. A read that fails here means that the job missed an object: add the entry again and run the job again.

## Related

- [Encryption reference](../reference/encryption.md#restoring-a-bucket-under-another-name): the field and the rules.
- [Encryption threat model](../explanation/encryption-threat-model.md): what a writer on the backend can do.
- [How to rotate encryption keys](rotate-encryption-keys.md): the re-encrypt job and its counts.
