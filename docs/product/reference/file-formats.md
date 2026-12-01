# File formats and delta compression

This page lists common file formats and says how well each one works with delta compression. Type an extension (`gz`) or a format name (`Debian`) in the filter box above the table to find a row, or pick an industry or a kind of file to see only those rows.

The proxy stores a new version of a file as a delta: the bytes that changed since an earlier version of a similar file in the same folder. A delta is small only when the two versions share long runs of identical bytes. Most formats that compress the whole file as one stream break this. A change near the start of the input changes the state of the compressor, so every compressed byte after the change is different, and the delta is about as large as the file. The rsyncable mode of gzip avoids this, as [Make a poor format delta well](#make-a-poor-format-delta-well) explains. [How delta compression works](../explanation/delta-compression.md) explains the mechanism.

Many formats are ZIP archives under the hood: Java and Android packages, Python wheels, browser extensions, Office documents, EPUB books and PyTorch models. ZIP compresses each member file on its own, so the members that did not change keep the same compressed bytes, and these formats delta well. The proxy tries a delta for all of them by default, except Apple Keynote (`.key`).

```delta-fit
good-title: Deltas well: the proxy stores only what changed
good-lane: Four versions of a `.tar` | one full copy, plus only the bytes that changed
good: Archives and disk images | .tar .zip .iso .img
good: Apps and packages | .jar .apk .whl .nupkg .exe .dll
good: AI models | .safetensors .gguf .onnx .pt
good: Databases | .sql .sqlite
poor-title: Stored whole: every version costs its full size
poor-lane: Four versions of a `.tar.xz` | four full copies
poor: Compressed archives | .tar.xz .tar.bz2 .zst .7z .rar
poor: Linux and Windows packages | .deb .rpm .snap .msi
poor: Photos, video and audio | .jpg .png .webp .mp4 .mov .mp3
poor: Encrypted files | .gpg .age .kdbx
fix: A plain `.tar.gz` is stored whole too. Make it with `gzip --rsyncable`, or use ZIP, and it deltas well.
```

## How to read the table

The **Delta fit** column has one of five values:

| Delta fit | Meaning |
|---|---|
| Good | Versions share most of their bytes. The proxy tries a delta by default. |
| Good — add it | Versions share most of their bytes, but the type is not on the built-in list. Add it to the bucket's `delta_extensions` to try deltas. |
| Depends | The result depends on how the file was made (for example, with or without compression). The proxy tries a delta by default. |
| Depends — add it | The result depends on how the file was made, and the type is not on the built-in list. |
| Poor | Versions share almost no bytes. The proxy stores these files whole. |

The **Industry** column names the fields where the format is common. A format that every field uses says **General**.

A file type on the built-in list is only a candidate. The proxy keeps a delta only when it is smaller than `max_delta_ratio` of the file, so a poor delta is stored whole and costs only the time of the attempt. To add or remove a type for one bucket, see [Delta-eligible file types](configuration.md#delta-eligible-file-types). For a format marked **Depends**, upload two versions to a test bucket and compare the stored size that the proxy reports in the `x-deltaglider-stored-size` response header.

The file browser shows a notice in a folder where the proxy stored three or more files of the kind **Compressed archive** or **Compressed package** whole. These are plain gzip files whose delta was too large to keep, and files of the types that the proxy never tries as a delta, such as bzip2, XZ, Zstandard and Debian packages. A gzip file that the proxy stored as a delta does not count.

## File formats by compression efficiency

| Extension | Format | Delta fit | Kind | Industry | What is inside |
|---|---|---|---|---|---|
| `.zip` | ZIP archive | Good | Archive | General | Each member file is compressed on its own (Deflate) |
| `.tar` | Tape archive, also `docker save` image exports and WebDataset shards | Good | Archive | General | Member files stored uncompressed, one after another |
| `.cpio` | cpio archive | Good — add it | Archive | Software, Embedded and IoT | Member files stored uncompressed, one after another |
| `.a`, `.lib` | Static library | Good — add it | Archive | Software | Object files in an `ar` or COFF archive, uncompressed |
| `.jar` | Java archive | Good | Package | Software | ZIP |
| `.war` | Java web application archive | Good | Package | Software | ZIP |
| `.ear` | Java enterprise application archive | Good | Package | Software | ZIP |
| `.aar` | Android library | Good | Package | Mobile | ZIP |
| `.apk` | Android package | Good | Package | Mobile, Games | ZIP. An Alpine Linux package also ends in `.apk`, but it is gzip streams and deltas poorly |
| `.aab` | Android App Bundle | Good | Package | Mobile, Games | ZIP |
| `.xapk`, `.apks` | Android split-APK bundle | Good | Package | Mobile, Games | ZIP of APK files |
| `.ipa` | iOS app archive | Good | Package | Mobile, Games | ZIP |
| `.whl` | Python wheel | Good | Package | Software, AI and ML | ZIP |
| `.egg` | Python egg | Good | Package | Software | ZIP |
| `.nupkg` | NuGet package | Good | Package | Software | ZIP |
| `.snupkg` | NuGet symbol package | Good | Package | Software | ZIP |
| `.vsix` | Visual Studio and VS Code extension | Good | Package | Software | ZIP |
| `.xpi` | Firefox and Thunderbird add-on | Good | Package | Software | ZIP |
| `.crx` | Chrome extension | Good | Package | Software | ZIP with a signature header |
| `.hpi`, `.jpi` | Jenkins plugin | Good | Package | Software | ZIP |
| `.appx`, `.msix`, `.appxbundle`, `.msixbundle` | Windows app package | Good | Package | Software, Games | ZIP |
| `.epub` | EPUB e-book | Good | Document | Office, Media | ZIP of XHTML, CSS and images |
| `.docx`, `.docm`, `.dotx` | Microsoft Word document | Depends | Document | Office | ZIP of XML parts. Unchanged parts such as images delta well; the edited text part is compressed again as a whole |
| `.xlsx`, `.xlsm`, `.xltx` | Microsoft Excel workbook | Depends | Document | Office, Data | ZIP of XML parts (same as Word) |
| `.pptx`, `.pptm`, `.potx` | Microsoft PowerPoint presentation | Depends | Document | Office | ZIP of XML parts and media (same as Word) |
| `.vsdx` | Microsoft Visio drawing | Depends | Document | Office | ZIP of XML parts (same as Word) |
| `.odt`, `.ods`, `.odp`, `.odg` | OpenDocument (LibreOffice) file | Depends | Document | Office | ZIP of XML parts (same as Word) |
| `.pages`, `.numbers` | Apple Pages and Numbers document | Depends | Document | Office | ZIP of Snappy-compressed parts |
| `.key` | Apple Keynote presentation | Depends — add it | Document | Office | ZIP of Snappy-compressed parts. Not on the built-in list, because `.key` also names TLS and SSH private keys |
| `.pdf` | PDF document | Poor | Document | Office, Architecture and CAD | Objects compressed one by one. A regenerated PDF shares few bytes with the old one |
| `.txt` | Plain text | Good — add it | Document | General | Text |
| `.iso` | ISO 9660 disc image | Good | Disk image | General, Games | A file system, uncompressed |
| `.img` | Raw disk image | Good | Disk image | General, Embedded and IoT | A file system, uncompressed |
| `.bin` | Raw binary, firmware image or Hugging Face `pytorch_model.bin` | Good | Disk image | Embedded and IoT, AI and ML | Uncompressed bytes (a `pytorch_model.bin` is a ZIP with stored tensors) |
| `.raw` | Raw disk image | Good | Disk image | General | A file system, uncompressed |
| `.fw` | Firmware image | Good | Disk image | Embedded and IoT | Usually uncompressed bytes |
| `.rom` | ROM image | Good | Disk image | Embedded and IoT, Games | Uncompressed bytes |
| `.uf2`, `.hex` | Microcontroller firmware (UF2, Intel HEX) | Good — add it | Disk image | Embedded and IoT | Uncompressed blocks or hex text |
| `.srec`, `.s19` | Motorola S-record firmware | Good — add it | Disk image | Embedded and IoT | Hex text |
| `.swu` | SWUpdate image | Depends — add it | Disk image | Embedded and IoT | A cpio archive of images. The images inside can be compressed |
| `.vhd`, `.vhdx` | Hyper-V virtual disk | Good | Disk image | Software | Disk blocks, uncompressed |
| `.vdi` | VirtualBox virtual disk | Good | Disk image | Software | Disk blocks, uncompressed |
| `.vmdk` | VMware virtual disk | Depends | Disk image | Software | Disk blocks. A stream-optimized VMDK (from an OVA export) is compressed and deltas poorly |
| `.qcow2` | QEMU copy-on-write disk | Depends | Disk image | Software | Disk clusters. `qemu-img convert -c` compresses the clusters, and then deltas are poor |
| `.dmg` | Apple disk image | Depends | Disk image | Software | The UDRW, UDTO and UDSP variants are uncompressed. The usual UDZO, ULFO, ULMO and UDBZ variants are compressed and delta poorly |
| `.wim` | Windows Imaging Format | Depends — add it | Disk image | Software | Chunks compressed on their own (XPRESS or LZX) |
| `.esd` | Windows Electronic Software Download image | Poor | Disk image | Software | Solid LZMS compression |
| `.ova` | Open Virtual Appliance | Poor | Disk image | Software | A tar with a stream-optimized (compressed) VMDK |
| `.exe` | Windows executable | Good | Executable | Software, Games | Machine code and resources, uncompressed |
| `.dll` | Windows library | Good | Executable | Software, Games | Machine code and resources, uncompressed |
| `.so` | Linux shared library | Good | Executable | Software, Mobile | Machine code, uncompressed |
| `.dylib` | macOS shared library | Good | Executable | Software | Machine code, uncompressed |
| `.wasm` | WebAssembly module | Good | Executable | Software | Bytecode, uncompressed |
| `.elf`, `.efi` | ELF executable, UEFI application | Good — add it | Executable | Software, Embedded and IoT | Machine code, uncompressed |
| `.pdb` | Windows debug symbols | Good — add it | Executable | Software, Games | Uncompressed symbol data |
| `.llamafile` | llamafile (model weights in an executable) | Good | Executable | AI and ML | An executable ZIP with stored weights |
| `.safetensors` | Safetensors model weights | Good | Model | AI and ML | Uncompressed tensors |
| `.gguf` | GGUF model (llama.cpp) | Good | Model | AI and ML | Quantized tensors, uncompressed |
| `.ggml` | GGML model (older llama.cpp) | Good — add it | Model | AI and ML | Quantized tensors, uncompressed |
| `.onnx` | ONNX model | Good | Model | AI and ML | Protocol Buffers with uncompressed tensors |
| `.ckpt` | Model checkpoint (PyTorch Lightning, TensorFlow) | Good | Model | AI and ML | Uncompressed tensors |
| `.pt`, `.pth` | PyTorch model | Good | Model | AI and ML | ZIP with stored (uncompressed) tensors |
| `.h5` | HDF5 data or Keras weights | Depends | Model | AI and ML, Science and health | Datasets in chunks. Chunks can use gzip or LZF compression |
| `.keras` | Keras model | Good | Model | AI and ML | ZIP of the model config and HDF5 weights |
| `.npy` | NumPy array | Good | Model | AI and ML, Science and health | One uncompressed array |
| `.npz` | NumPy array archive | Depends | Model | AI and ML, Science and health | ZIP of `.npy` arrays. `numpy.savez` stores them; `numpy.savez_compressed` deflates each one |
| `.pkl`, `.pickle` | Python pickle | Good — add it | Model | AI and ML, Data | Uncompressed serialized objects |
| `.joblib` | joblib dump (scikit-learn models) | Depends — add it | Model | AI and ML | Pickled objects, compressed only when the caller asks for it |
| `.msgpack` | MessagePack weights (Flax) | Good — add it | Model | AI and ML | Uncompressed serialized tensors |
| `.tflite` | TensorFlow Lite model | Good — add it | Model | AI and ML, Mobile | FlatBuffers with uncompressed tensors |
| `.pb` | TensorFlow graph | Good — add it | Model | AI and ML | Protocol Buffers, uncompressed |
| `.mlmodel` | Core ML model | Good — add it | Model | AI and ML, Mobile | Protocol Buffers with uncompressed weights |
| `.nemo` | NVIDIA NeMo model | Depends — add it | Model | AI and ML | A tar of the config and the checkpoint. Some versions compress it with gzip |
| `.faiss` | FAISS vector index | Good — add it | Model | AI and ML | Uncompressed index data |
| `.tfrecord` | TensorFlow records | Depends — add it | Data | AI and ML | Records, uncompressed unless written with gzip or zlib |
| `.sql` | SQL dump | Good | Database | General | Text |
| `.dump` | Database dump (for example `pg_dump`) | Depends | Database | General | `pg_dump -Fc` compresses by default; plain format and `-Z0` delta well |
| `.sqlite`, `.db` | SQLite database | Good | Database | General, Mobile | Uncompressed pages |
| `.sqlite3` | SQLite database | Good — add it | Database | General | Uncompressed pages |
| `.bak` | Backup file (for example SQL Server) | Depends | Database | General | Uncompressed, unless the backup was made `WITH COMPRESSION` |
| `.backup` | Backup file | Depends | Database | General | Depends on the tool that made it |
| `.csv`, `.tsv` | Comma- or tab-separated values | Good — add it | Data | Data, Science and health | Text |
| `.json`, `.jsonl`, `.ndjson` | JSON and JSON Lines | Good — add it | Data | Data, AI and ML | Text |
| `.xml` | XML | Good — add it | Data | General | Text |
| `.arrow`, `.feather` | Apache Arrow IPC | Good — add it | Data | Data, AI and ML | Columns, uncompressed by default |
| `.parquet` | Apache Parquet | Poor | Data | Data, AI and ML | Column pages compressed with Snappy, gzip or zstd |
| `.orc` | Apache ORC | Poor | Data | Data | Column stripes compressed with zlib, Snappy or zstd |
| `.hdf5` | HDF5 data | Depends — add it | Data | Science and health | Datasets in chunks. Chunks can use gzip or LZF compression |
| `.nc` | NetCDF (climate and ocean data) | Depends — add it | Data | Science and health, Geospatial | NetCDF-4 is HDF5; chunks can be compressed |
| `.mat` | MATLAB data | Depends — add it | Data | Science and health | Version 7 files compress each variable with zlib; `-v7.3` files are HDF5 |
| `.fits` | FITS (astronomy images and tables) | Good — add it | Data | Science and health | Uncompressed arrays and tables |
| `.fastq`, `.fq` | FASTQ sequencing reads | Good — add it | Data | Science and health | Text |
| `.vcf` | Variant Call Format | Good — add it | Data | Science and health | Text |
| `.bam`, `.cram` | Aligned sequencing reads | Poor | Data | Science and health | BGZF (blocked gzip) or CRAM compression |
| `.dcm` | DICOM medical image | Depends — add it | Image | Science and health | Pixel data uncompressed, or compressed with JPEG or JPEG 2000 |
| `.nii` | NIfTI brain image | Good — add it | Image | Science and health | An uncompressed volume. A `.nii.gz` is gzip and deltas well only when it is made with `gzip --rsyncable` |
| `.sha1`, `.sha256`, `.sha512` | Checksum file | Poor | Data | Software | Text. The proxy always stores checksum files as they are; a bucket cannot add them |
| `.pak` | Game asset package (Unreal Engine, id Tech) | Depends — add it | Game asset | Games | Asset files stored one after another. Unreal can compress each file on its own (Oodle or zlib) |
| `.utoc`, `.ucas` | Unreal Engine IoStore container | Depends — add it | Game asset | Games | Asset chunks, each compressed on its own block by block |
| `.uasset`, `.umap` | Unreal Engine asset and map | Good — add it | Game asset | Games | Uncompressed serialized asset data |
| `.unity3d`, `.bundle` | Unity AssetBundle | Depends — add it | Game asset | Games | LZ4 chunks compress on their own and delta in part; an LZMA bundle compresses as a whole and deltas poorly |
| `.assets`, `.resS` | Unity serialized assets and resources | Good — add it | Game asset | Games | Uncompressed serialized data |
| `.pck` | Godot pack | Good — add it | Game asset | Games | Asset files stored uncompressed |
| `.vpk` | Valve pack (Source engine) | Good — add it | Game asset | Games | Asset files stored uncompressed |
| `.bsa`, `.ba2` | Bethesda archive | Depends — add it | Game asset | Games | Asset files, each optionally compressed on its own |
| `.wad` | WAD (Doom engine) | Good — add it | Game asset | Games | Lumps stored uncompressed |
| `.bnk` | Wwise sound bank | Depends — add it | Game asset | Games | Sounds stored one after another; each sound keeps its bytes when it does not change |
| `.bank` | FMOD Studio bank | Depends — add it | Game asset | Games | Sounds stored one after another, each encoded on its own |
| `.wem` | Wwise encoded audio | Poor | Audio | Games | Vorbis or Opus compression |
| `.bik`, `.bk2` | Bink video | Poor | Video | Games | Video-codec compression |
| `.dds` | DirectDraw Surface texture | Good — add it | Image | Games, 3D and VFX | GPU block-compressed pixels in fixed-size blocks, so an unchanged area keeps its bytes |
| `.ktx2` | KTX 2 texture | Depends — add it | Image | Games, 3D and VFX | GPU block-compressed pixels; supercompression (zstd, Basis) compresses the whole level |
| `.tga` | Targa texture | Good — add it | Image | Games, 3D and VFX | Uncompressed or RLE-compressed pixels |
| `.fbx` | Autodesk FBX | Depends — add it | 3D model | Games, 3D and VFX | Binary nodes; large arrays can be zlib-compressed one by one |
| `.blend` | Blender file | Depends — add it | 3D model | Games, 3D and VFX | Uncompressed data blocks, unless **Compress** is on when saving |
| `.glb` | glTF binary | Depends — add it | 3D model | Games, 3D and VFX | Uncompressed buffers, unless Draco or meshopt compression is used |
| `.gltf` | glTF JSON | Good — add it | 3D model | Games, 3D and VFX | JSON text with external or embedded buffers |
| `.obj` | Wavefront OBJ | Good — add it | 3D model | 3D and VFX, Architecture and CAD | Text |
| `.stl` | STL mesh | Good — add it | 3D model | Architecture and CAD | Uncompressed triangles (binary or text) |
| `.ply` | PLY mesh or point cloud | Good — add it | 3D model | 3D and VFX, Science and health | Uncompressed vertices and faces |
| `.usd`, `.usdc` | Universal Scene Description (binary) | Depends — add it | 3D model | 3D and VFX | The crate format compresses some sections with LZ4 |
| `.usda` | Universal Scene Description (text) | Good — add it | 3D model | 3D and VFX | Text |
| `.usdz` | Universal Scene Description package | Good | 3D model | 3D and VFX, Mobile | ZIP with stored (uncompressed) members |
| `.abc` | Alembic cache | Good — add it | 3D model | 3D and VFX | Uncompressed geometry samples (Ogawa) |
| `.ma` | Maya ASCII scene | Good — add it | 3D model | 3D and VFX | Text |
| `.mb` | Maya binary scene | Good — add it | 3D model | 3D and VFX | Uncompressed binary chunks |
| `.max` | 3ds Max scene | Depends — add it | 3D model | 3D and VFX, Architecture and CAD | A compound file; the scene can be saved compressed |
| `.vdb` | OpenVDB volume | Depends — add it | 3D model | 3D and VFX | Sparse voxel grids, optionally compressed (Blosc or zip) |
| `.exr` | OpenEXR image | Depends — add it | Image | 3D and VFX, Media | Scanline blocks, uncompressed or compressed block by block (ZIP, PIZ, DWA) |
| `.dpx` | DPX film frame | Good — add it | Image | Media | Uncompressed pixels |
| `.3mf` | 3D Manufacturing Format | Depends | 3D model | Architecture and CAD | ZIP of XML parts |
| `.sketch` | Sketch design file | Depends | Document | Media | ZIP of JSON parts and images |
| `.dwg` | AutoCAD drawing | Depends — add it | CAD | Architecture and CAD | Binary sections; recent versions compress them |
| `.dxf` | AutoCAD Drawing Exchange Format | Good — add it | CAD | Architecture and CAD | Text (or uncompressed binary) |
| `.rvt`, `.rfa`, `.rte` | Autodesk Revit project, family and template | Depends — add it | CAD | Architecture and CAD | A compound file; most streams inside are compressed |
| `.ifc` | Industry Foundation Classes (BIM) | Good — add it | CAD | Architecture and CAD | STEP text |
| `.ifczip` | Compressed IFC | Poor | CAD | Architecture and CAD | A ZIP with one compressed IFC file |
| `.step`, `.stp` | STEP CAD model | Good — add it | CAD | Architecture and CAD | Text |
| `.iges`, `.igs` | IGES CAD model | Good — add it | CAD | Architecture and CAD | Text |
| `.skp` | SketchUp model | Depends — add it | CAD | Architecture and CAD | Binary model data |
| `.3dm` | Rhino model | Depends — add it | CAD | Architecture and CAD | Chunks, optionally compressed |
| `.sldprt`, `.sldasm`, `.slddrw` | SolidWorks part, assembly and drawing | Depends — add it | CAD | Architecture and CAD | A compound file; most streams inside are compressed |
| `.ipt`, `.iam` | Autodesk Inventor part and assembly | Depends — add it | CAD | Architecture and CAD | A compound file; most streams inside are compressed |
| `.nwd`, `.nwc` | Navisworks model and cache | Poor | CAD | Architecture and CAD | Compressed model data |
| `.las` | LAS point cloud (LiDAR) | Good — add it | Point cloud | Geospatial, Architecture and CAD | Uncompressed points |
| `.laz` | LAZ point cloud | Poor | Point cloud | Geospatial, Architecture and CAD | LASzip compression |
| `.e57` | E57 point cloud (laser scans) | Depends — add it | Point cloud | Architecture and CAD | Bit-packed points and XML; images inside are JPEG or PNG |
| `.pts`, `.xyz` | Text point cloud | Good — add it | Point cloud | Geospatial, Architecture and CAD | Text |
| `.shp`, `.shx`, `.dbf` | Esri shapefile | Good — add it | Data | Geospatial | Uncompressed records |
| `.gpkg` | GeoPackage | Good — add it | Database | Geospatial | A SQLite database |
| `.kml` | Keyhole Markup Language | Good — add it | Data | Geospatial | XML text |
| `.kmz` | Compressed KML | Depends | Data | Geospatial | ZIP of a KML file and images |
| `.gz` | gzip | Depends | Compressed archive | General | One Deflate stream over the whole file. A plain gzip file deltas poorly, and a file made with `gzip --rsyncable` or `pigz --rsyncable` deltas well |
| `.tar.gz`, `.tgz` | gzipped tar, also npm packages, Helm charts and Python sdists | Depends | Compressed archive | General, Software | A tar inside one Deflate stream. It deltas well only when it is made with `gzip --rsyncable` or `pigz --rsyncable` |
| `.bz2` | bzip2 | Poor | Compressed archive | General | bzip2 blocks over the whole file |
| `.tar.bz2`, `.tbz2`, `.tbz` | bzip2-compressed tar | Poor | Compressed archive | General | A tar inside bzip2 blocks |
| `.xz` | XZ | Poor | Compressed archive | General | One LZMA2 stream over the whole file |
| `.tar.xz`, `.txz` | XZ-compressed tar | Poor | Compressed archive | General | A tar inside one LZMA2 stream |
| `.lzma`, `.tlz` | LZMA | Poor | Compressed archive | General | One LZMA stream over the whole file |
| `.lz` | lzip | Poor | Compressed archive | General | One LZMA stream over the whole file |
| `.zst`, `.zstd` | Zstandard | Poor | Compressed archive | General | One zstd stream over the whole file. `zstd --rsyncable` helps much less than the rsyncable mode of gzip |
| `.tar.zst`, `.tzst` | Zstandard-compressed tar | Poor | Compressed archive | General | A tar inside one zstd stream |
| `.lz4` | LZ4 | Poor | Compressed archive | General | LZ4 frames over the whole file |
| `.lzo` | LZO | Poor | Compressed archive | General | LZO blocks over the whole file |
| `.br` | Brotli | Poor | Compressed archive | General | One Brotli stream over the whole file |
| `.sz` | Snappy (framed) | Poor | Compressed archive | General | Snappy frames over the whole file |
| `.zlib`, `.zz` | zlib | Poor | Compressed archive | General | One Deflate stream over the whole file |
| `.z`, `.taz` | Unix compress | Poor | Compressed archive | General | One LZW stream over the whole file |
| `.7z` | 7-Zip | Poor | Compressed archive | General | Solid LZMA or LZMA2 compression over many member files |
| `.rar` | RAR | Poor | Compressed archive | General | Solid or per-file RAR compression |
| `.cab` | Windows Cabinet | Poor | Compressed archive | Software | MSZIP or LZX compression over folders of files |
| `.arj` | ARJ | Poor | Compressed archive | General | Compressed member files |
| `.lzh`, `.lha` | LHA | Poor | Compressed archive | General | LZH-compressed member files |
| `.sit`, `.sitx` | StuffIt | Poor | Compressed archive | General | Compressed member files |
| `.squashfs`, `.sqfs` | SquashFS file system image | Poor | Compressed archive | Software, Embedded and IoT | A file system compressed with gzip, xz, lz4 or zstd |
| `.deb`, `.udeb` | Debian and Ubuntu package | Poor | Compressed package | Software | An `ar` archive of xz-, zstd- or gzip-compressed tars |
| `.rpm` | RPM package (Red Hat, Fedora, SUSE) | Poor | Compressed package | Software | A cpio payload compressed with zstd, xz or gzip |
| `.pkg.tar.zst`, `.pkg.tar.xz` | Arch Linux package | Poor | Compressed package | Software | A zstd- or xz-compressed tar |
| `.ipk`, `.opk` | OpenWrt and opkg package | Poor | Compressed package | Embedded and IoT | gzip-compressed tars |
| `.mender` | Mender update artifact | Poor | Compressed package | Embedded and IoT | A tar with a compressed payload |
| `.raucb` | RAUC update bundle | Poor | Compressed package | Embedded and IoT | A SquashFS image |
| `.crate` | Rust crate | Poor | Compressed package | Software | A gzip-compressed tar |
| `.gem` | Ruby gem | Poor | Compressed package | Software | A tar of gzip-compressed files |
| `.conda` | conda package | Poor | Compressed package | Software, AI and ML | A ZIP of zstd-compressed tars |
| `.box` | Vagrant box | Poor | Compressed package | Software | Usually a gzip-compressed tar of a disk image |
| `.snap` | Snap package | Poor | Compressed package | Software | A SquashFS image |
| `.appimage` | AppImage | Poor | Compressed package | Software | A small executable and a SquashFS image |
| `.flatpak` | Flatpak bundle | Poor | Compressed package | Software | Compressed OSTree objects |
| `.msi` | Windows Installer package | Poor | Compressed package | Software | A compound file with Cabinet-compressed streams |
| `.pkg` | macOS installer package | Poor | Compressed package | Software | A XAR archive with a compressed payload. A FreeBSD `.pkg` is a compressed tar |
| `.bmp` | Bitmap image | Good — add it | Image | General | Uncompressed pixels |
| `.tif`, `.tiff` | TIFF and GeoTIFF image | Depends — add it | Image | Media, Geospatial, Science and health | Uncompressed, or compressed tile by tile with LZW, Deflate or JPEG |
| `.psd`, `.psb` | Photoshop document | Depends — add it | Image | Media | Layers stored raw or RLE-compressed |
| `.jpg`, `.jpeg` | JPEG image | Poor | Image | General | Lossy compression |
| `.png` | PNG image | Poor | Image | General | Deflate compression |
| `.gif` | GIF image | Poor | Image | General | LZW compression |
| `.webp` | WebP image | Poor | Image | General | Lossy or lossless compression |
| `.avif`, `.heic`, `.heif` | AVIF and HEIF images | Poor | Image | General | Video-codec compression |
| `.jxl` | JPEG XL image | Poor | Image | General | Lossy or lossless compression |
| `.cr2`, `.cr3`, `.nef`, `.arw`, `.dng` | Camera raw photo | Poor | Image | Media | Sensor data, usually compressed. Each photo is a new file, not a version |
| `.wav`, `.aiff` | Uncompressed audio | Depends — add it | Audio | Media, Games | PCM samples |
| `.mp3` | MP3 audio | Poor | Audio | General | Lossy compression |
| `.aac`, `.m4a` | AAC audio | Poor | Audio | General | Lossy compression |
| `.ogg`, `.opus` | Ogg Vorbis and Opus audio | Poor | Audio | General, Games | Lossy compression |
| `.flac` | FLAC audio | Poor | Audio | Media | Lossless compression |
| `.mp4`, `.m4v` | MPEG-4 video | Poor | Video | General | Video-codec compression |
| `.mov` | QuickTime video, including ProRes | Poor | Video | Media | Video-codec compression |
| `.mxf` | Material Exchange Format | Poor | Video | Media | Video-codec compression |
| `.mkv` | Matroska video | Poor | Video | General | Video-codec compression |
| `.webm` | WebM video | Poor | Video | General | Video-codec compression |
| `.avi` | AVI video | Poor | Video | General | Usually video-codec compression |
| `.braw`, `.r3d` | Blackmagic RAW and REDCODE video | Poor | Video | Media | Compressed sensor data |
| `.prproj` | Adobe Premiere Pro project | Poor | Document | Media | gzip-compressed XML |
| `.ttf`, `.otf` | TrueType and OpenType font | Good — add it | Font | General | Uncompressed font tables |
| `.woff` | WOFF web font | Poor | Font | Software | Font tables compressed one by one with zlib |
| `.woff2` | WOFF2 web font | Poor | Font | Software | Brotli compression over the whole font |
| `.gpg`, `.pgp` | OpenPGP encrypted file | Poor | Encrypted | Security | Encrypted bytes, which look random |
| `.age` | age encrypted file | Poor | Encrypted | Security | Encrypted bytes, which look random |
| `.enc` | Encrypted file | Poor | Encrypted | Security | Encrypted bytes, which look random |
| `.kdbx` | KeePass database | Poor | Encrypted | Security | Encrypted bytes, which look random |

## Make a poor format delta well

You can often change the build, export or backup step so that it writes a format that deltas well:

- Compress with `gzip --rsyncable` or `pigz --rsyncable` instead of plain gzip, XZ or Zstandard. In this mode, the compressor starts a new block at points that depend on the content, so a change alters only the compressed bytes near it. The proxy tries a delta for `.gz` and `.tgz` files by default.
- Use ZIP when the tools that read the file accept it. ZIP compresses each member file on its own, so the members that did not change keep their compressed bytes.
- An uncompressed `.tar` also deltas well. However, the proxy stores the first version in each folder (the baseline) and the new bytes in each delta without compression, so a `.tar` usually takes more space in the bucket than a `.tar.gz` made with `gzip --rsyncable`.
- Turn off the compression option of the tool that writes the file, when it has one: an uncompressed Blender file, a glTF without Draco, a Unity bundle with LZ4 instead of LZMA, an uncompressed OpenEXR, a NumPy archive from `numpy.savez`, a plain `pg_dump`.
- Encrypt with the proxy instead of before the upload. The proxy computes the delta first and then encrypts what it stores ([How to encrypt data at rest](../how-to/encrypt-data-at-rest.md)).

The table below shows what the proxy stores for two versions of a source tree. The tree is 37 MB as a `.tar` and 18 MB as a `.tar.gz`. Each value is the baseline (the first version, stored whole) plus what the proxy stores for the second version. A delta that is larger than `max_delta_ratio` (75%) of the file is not kept, so that version is stored whole.

| Format | Small change (one commit) | Larger change (15 commits) |
|---|---|---|
| `.tar` | 36.6 MB | 45.2 MB |
| `.tar.gz`, plain gzip | 35.9 MB (second version stored whole) | 36.1 MB (second version stored whole) |
| `.tar.gz`, `gzip --rsyncable` | 18.3 MB | 27.9 MB |
| `.tar.zst`, `zstd --rsyncable` | 20.6 MB | 36.0 MB (second version stored whole) |
| `.zip` | 18.8 MB | 28.0 MB |

Each delta of the `.tar` is smaller than the delta of the rsyncable `.tar.gz`. A change in the `.tar` alters only the changed bytes, but a change in the `.tar.gz` alters the whole compressed block around it. Over many versions, the larger baseline of the `.tar` therefore matters less.

## Related

- Concept: [How delta compression works](../explanation/delta-compression.md)
- Reference: [Delta-eligible file types](configuration.md#delta-eligible-file-types)
- How-to: [Set bucket compression and quotas](../how-to/set-bucket-compression-and-quotas.md)
