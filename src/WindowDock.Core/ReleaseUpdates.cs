using System.IO.Compression;
using System.Net;
using System.Security.Cryptography;
using System.Text.Json;

namespace WindowDock;

internal sealed record ReleaseOffer(string Version, string Notes, long PackageLength, string? PublishedDigest = null)
{
    internal string PackageName => $"WindowDock-{Version}-win-x64.zip";
    internal Uri Asset(string name) => new($"https://github.com/poikilometis/WindowDock/releases/download/v{Version}/{name}");
}

internal static class ReleaseUpdates
{
    private const long PackageLimit = 192L * 1024 * 1024;
    private const long ExtractLimit = 420L * 1024 * 1024;
    private const int MaximumEntries = 4096;
    private const string InvalidWindowsNameCharacters = "<>:\"/\\|?*";
    private static readonly Uri LatestRelease = new("https://api.github.com/repos/poikilometis/WindowDock/releases/latest");
    private static readonly HttpClient client = new(new HttpClientHandler { AllowAutoRedirect = false }) { Timeout = TimeSpan.FromSeconds(30) };

    static ReleaseUpdates() => client.DefaultRequestHeaders.UserAgent.ParseAdd("WindowDock/" + RuntimePaths.ProductVersion);

    internal static bool TryVersion(string? value, out Version version)
    {
        if (Version.TryParse(value, out var parsed) && parsed.Build >= 0 && parsed.Revision < 0 && parsed.ToString() == value)
        {
            version = parsed;
            return true;
        }
        version = new();
        return false;
    }

    internal static async Task<ReleaseOffer?> LatestAsync(CancellationToken cancellation)
    {
        using var response = await GetAsync(LatestRelease, cancellation).ConfigureAwait(false);
        if (response.StatusCode == HttpStatusCode.NotFound) return null;
        response.EnsureSuccessStatusCode();
        await using var content = await response.Content.ReadAsStreamAsync(cancellation).ConfigureAwait(false);
        using var buffer = new MemoryStream();
        await CopyBoundedAsync(content, buffer, 1024 * 1024, cancellation).ConfigureAwait(false);
        return Parse(buffer.ToArray(), RuntimePaths.ProductVersion);
    }

    internal static ReleaseOffer? Parse(byte[] payload, string currentVersion)
    {
        using var json = JsonDocument.Parse(payload);
        var root = json.RootElement;
        if (root.GetProperty("draft").GetBoolean() || root.GetProperty("prerelease").GetBoolean()) return null;
        var tag = root.GetProperty("tag_name").GetString();
        if (tag is null || !tag.StartsWith('v') || !TryVersion(tag[1..], out var offered)) return null;
        if (!Version.TryParse(currentVersion.Split('-')[0], out var current) ||
            offered < current || offered == current && !currentVersion.Contains('-')) return null;

        var filename = $"WindowDock-{offered}-win-x64.zip";
        long size = 0;
        string? digest = null;
        var checksum = false;
        foreach (var asset in root.GetProperty("assets").EnumerateArray())
        {
            var name = asset.GetProperty("name").GetString();
            if (name == filename)
            {
                size = asset.GetProperty("size").GetInt64();
                if (asset.TryGetProperty("digest", out var published) && published.ValueKind == JsonValueKind.String &&
                    published.GetString() is { } hash && hash.StartsWith("sha256:", StringComparison.Ordinal) && IsDigest(hash[7..]))
                    digest = hash[7..];
            }
            if (name == filename + ".sha256") checksum = true;
        }
        if (!checksum || size <= 0 || size > PackageLimit) return null;

        var notes = root.TryGetProperty("body", out var body) && body.ValueKind == JsonValueKind.String ? body.GetString() ?? "" : "";
        return new(offered.ToString(), notes[..Math.Min(notes.Length, 32000)], size, digest);
    }

    internal static async Task<string> DownloadAsync(ReleaseOffer release, string destination, CancellationToken cancellation)
    {
        using var checksum = await GetAsync(release.Asset(release.PackageName + ".sha256"), cancellation).ConfigureAwait(false);
        checksum.EnsureSuccessStatusCode();
        await using var checksumStream = await checksum.Content.ReadAsStreamAsync(cancellation).ConfigureAwait(false);
        using var text = new MemoryStream();
        await CopyBoundedAsync(checksumStream, text, 4096, cancellation).ConfigureAwait(false);
        var digest = System.Text.Encoding.UTF8.GetString(text.ToArray()).Trim().Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
        if (digest.Length != 2 || digest[1] != release.PackageName || !IsDigest(digest[0]))
            throw new InvalidDataException("Invalid WindowDock release checksum.");

        using var zip = await GetAsync(release.Asset(release.PackageName), cancellation).ConfigureAwait(false);
        zip.EnsureSuccessStatusCode();
        if (zip.Content.Headers.ContentLength is { } length && length != release.PackageLength)
            throw new InvalidDataException("The update archive has an unexpected length.");
        using var hash = IncrementalHash.CreateHash(HashAlgorithmName.SHA256);
        long copied;
        await using (var output = new FileStream(destination, FileMode.CreateNew, FileAccess.Write, FileShare.None, 81920,
                         FileOptions.Asynchronous | FileOptions.SequentialScan))
        await using (var input = await zip.Content.ReadAsStreamAsync(cancellation).ConfigureAwait(false))
            copied = await CopyBoundedAsync(input, output, release.PackageLength, cancellation, hash).ConfigureAwait(false);
        if (copied != release.PackageLength) throw new InvalidDataException("The update archive is incomplete.");
        var actual = Convert.ToHexString(hash.GetHashAndReset());
        if (!actual.Equals(digest[0], StringComparison.OrdinalIgnoreCase)) throw new InvalidDataException("The update archive failed its checksum.");
        if (release.PublishedDigest is { } published && !actual.Equals(published, StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("The update archive disagrees with the GitHub asset digest.");
        return actual;
    }

    private static async Task<HttpResponseMessage> GetAsync(Uri uri, CancellationToken cancellation)
    {
        for (var redirect = 0; redirect < 6; redirect++)
        {
            if (uri.Scheme != Uri.UriSchemeHttps || !uri.IsDefaultPort || uri.UserInfo.Length != 0 ||
                uri.Host is not ("api.github.com" or "github.com" or "release-assets.githubusercontent.com" or "objects.githubusercontent.com"))
                throw new InvalidDataException("The release download attempted to leave GitHub.");
            var response = await client.GetAsync(uri, HttpCompletionOption.ResponseHeadersRead, cancellation).ConfigureAwait(false);
            if ((int)response.StatusCode is not (301 or 302 or 303 or 307 or 308)) return response;
            var next = response.Headers.Location;
            response.Dispose();
            if (next is null) break;
            uri = next.IsAbsoluteUri ? next : new Uri(uri, next);
        }
        throw new HttpRequestException("The release download redirected too many times.");
    }

    private static async Task<long> CopyBoundedAsync(Stream input, Stream output, long limit,
        CancellationToken cancellation, IncrementalHash? hash = null)
    {
        var buffer = new byte[81920];
        long total = 0;
        int size;
        while ((size = await input.ReadAsync(buffer, cancellation).ConfigureAwait(false)) > 0)
        {
            total += size;
            if (total > limit) throw new InvalidDataException("The update download is larger than expected.");
            hash?.AppendData(buffer, 0, size);
            await output.WriteAsync(buffer.AsMemory(0, size), cancellation).ConfigureAwait(false);
        }
        return total;
    }

    internal static bool IsDigest(string digest) => digest.Length == 64 && digest.All(Uri.IsHexDigit);

    internal static void ExtractVerified(string archive, string directory, string digest)
    {
        using var file = File.OpenRead(archive);
        if (file.Length > PackageLimit || !IsDigest(digest) ||
            !Convert.ToHexString(SHA256.HashData(file)).Equals(digest, StringComparison.OrdinalIgnoreCase))
            throw new InvalidDataException("The update archive failed its checksum.");
        file.Position = 0;
        if (Directory.Exists(directory) && ((File.GetAttributes(directory) & FileAttributes.ReparsePoint) != 0 ||
            Directory.EnumerateFileSystemEntries(directory).Any()))
            throw new InvalidDataException("The update requires an empty staging directory.");
        using var zip = new ZipArchive(file, ZipArchiveMode.Read);
        if (zip.Entries.Count > MaximumEntries) throw new InvalidDataException("The update archive has too many files.");
        var paths = new Dictionary<string, bool>(StringComparer.OrdinalIgnoreCase);
        var files = new List<(ZipArchiveEntry Entry, string Path)>();
        long total = 0;
        foreach (var entry in zip.Entries)
        {
            var name = entry.FullName.Replace('\\', '/');
            var folder = name.EndsWith('/');
            var segments = (folder ? name[..^1] : name).Split('/');
            if (name.Length > 512 || segments.Length > 32 || segments.Any(segment => !ValidWindowsName(segment)) ||
                segments[0].Equals("data", StringComparison.OrdinalIgnoreCase) ||
                segments[0].StartsWith(".windowdock-update-", StringComparison.OrdinalIgnoreCase) ||
                segments[0].Equals(".windowdock-update.lock", StringComparison.OrdinalIgnoreCase) ||
                (entry.ExternalAttributes & (int)FileAttributes.ReparsePoint) != 0 || (entry.ExternalAttributes >> 16 & 0xF000) == 0xA000)
                throw new InvalidDataException("The update archive contains an invalid path.");

            var path = "";
            for (var index = 0; index < segments.Length; index++)
            {
                path = Path.Combine(path, segments[index]);
                var isDirectory = folder || index < segments.Length - 1;
                if (!paths.TryAdd(path, isDirectory) && (!isDirectory || !paths[path]))
                    throw new InvalidDataException("The update archive contains conflicting paths.");
            }
            if (folder) continue;
            if (entry.Length > ExtractLimit - total) throw new InvalidDataException("The extracted update exceeds its size limit.");
            total += entry.Length;
            files.Add((entry, Path.Combine(directory, path)));
        }

        var buffer = new byte[81920];
        foreach (var (entry, path) in files)
        {
            Directory.CreateDirectory(Path.GetDirectoryName(path)!);
            using var input = entry.Open();
            var remaining = entry.Length;
            using (var output = new FileStream(path, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                int count;
                while ((count = input.Read(buffer)) > 0)
                {
                    if (count > remaining) throw new InvalidDataException("An update file exceeds its declared size.");
                    output.Write(buffer, 0, count);
                    remaining -= count;
                }
            }
            if (remaining != 0) throw new InvalidDataException("The update archive contains an incomplete file.");
            File.SetLastWriteTime(path, entry.LastWriteTime.LocalDateTime);
        }
    }

    internal static bool ValidWindowsName(string name)
    {
        if (name is "" or "." or ".." || name.Length > 255 || name.EndsWith('.') || name.EndsWith(' ') ||
            name.AsSpan().IndexOfAny(InvalidWindowsNameCharacters) >= 0 || name.Any(character => character < ' ')) return false;
        var stem = name.Split('.', 2)[0].TrimEnd(' ').ToUpperInvariant();
        return stem is not ("CON" or "PRN" or "AUX" or "NUL" or "CONIN$" or "CONOUT$") &&
            (stem.Length != 4 || !(stem.StartsWith("COM", StringComparison.Ordinal) || stem.StartsWith("LPT", StringComparison.Ordinal)) ||
             !"123456789¹²³".Contains(stem[^1]));
    }
}
