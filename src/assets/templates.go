package assets

type App struct {
	Id                  string
	Status              int
	Name                string
	ModTime             string
	WorkflowUrl         string
	InstallUrl          string
	DownloadSignedUrl   string
	DownloadUnsignedUrl string
	DownloadTweaksUrl   string
	TwoFactorUrl        string
	ResignUrl           string
	DeleteUrl           string
	RenameUrl           string
	ProfileName         string
	BundleId            string
	TweakCount          int
	// failed: what to do about it, e.g. log in to the Apple ID again
	FailHint     string
	FailLink     string
	FailLinkText string
	// from the IPA's Info.plist: "1.2.1 (121) · 16.5 GiB · iOS 17.0+", and the uploaded file's name
	// when the title is the app's display name instead
	Details  string
	FileName string
}

const (
	AppStatusProcessing = 0
	AppStatusSigned     = 1
	AppStatusFailed     = 2
	AppStatusWaiting    = 3
)

type Profile struct {
	Id        string
	Name      string
	IsAccount bool
	// signs with an Apple ID team: App IDs and provisioning profiles are created per app
	IsAppleId bool
}

type Builder struct {
	Id   string
	Name string
}

type FormNames struct {
	FormFileId          string
	FormFileUrl         string
	FormTweakIds        string
	FormProfileId       string
	FormBuilderId       string
	FormAppDebug        string
	FormWildcard        string
	FormAllDevices      string
	FormMac             string
	FormFileShare       string
	FormToken           string
	FormId              string
	FormIdOriginal      string
	FormIdProv          string
	FormIdCustom        string
	FormIdCustomText    string
	FormIdEncode        string
	FormIdPatch         string
	FormIdForceOriginal string
	FormBundleName      string
	FormFileLocal       string
}

type IndexData struct {
	Apps     []App
	Profiles []Profile
	Builders []Builder
	// import_dir is set: apps on the server can be signed from the web UI
	ImportEnabled bool
	// links to the Apple ID page / the in-process signing logs
	AppleIdEnabled bool
	LocalBuilder   bool
	ImportFiles    []ImportFile
	FormNames
}

type ImportFile struct {
	Name string
	Size string
}

type ManifestData struct {
	DownloadUrl string
	BundleId    string
	Title       string
	Version     string
}

type RenameData struct {
	AppName string
}

type InstallData struct {
	ManifestUrl string
	AppName     string
}
