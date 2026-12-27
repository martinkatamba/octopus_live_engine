package octopus_live

import "github.com/martinkatamba/octopus_live_engine/go/pkg/domain/services"

// A route with `files:` takes multipart/form-data (decisions D43, D45). The
// job's data holds each file's descriptor (id, filename, content_type, size,
// sha256), never its bytes; an activity reads them with FileBytes, or opens
// FilePath. The bytes are kept in a private temporary directory in this
// process for the file's `keep` (an hour by default), or until DiscardFile.

// UploadGone names the error of reading a file that isn't kept any more: a
// 410, which isn't retried.
const UploadGone = services.UploadGone

// FileBytes are the bytes of the file a descriptor names. The descriptor
// must carry the file's sha256 as well as its id. A file that isn't kept any
// more is an UploadGone error: return it from the activity and the step
// fails with 410.
func FileBytes(descriptor interface{}) ([]byte, error) { return services.FileBytes(descriptor) }

// FilePath is where the file a descriptor names is kept (see FileBytes).
func FilePath(descriptor interface{}) (string, error) { return services.FilePath(descriptor) }

// DiscardFile lets go of a file now, instead of when its keep runs out. A
// file that's gone already is no error.
func DiscardFile(descriptor interface{}) { services.DiscardFile(descriptor) }

// IsUploadGone says whether err is an UploadGone error.
func IsUploadGone(err error) bool { return services.IsUploadGone(err) }
