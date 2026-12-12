//! Portfolio-specific checks on bodies already downloaded by the page probes.

use crate::config::{HOME_TITLE, MCP_PATH, MCP_TOOLS, SITE_ORIGIN};
use scraper::{Html, Selector};

#[derive(Clone, Debug, Default)]
pub struct Content {
    pub latest_article: Option<String>,
    pub urls: Option<usize>,
}

pub fn validate(path: &str, body: &[u8]) -> Result<Content, String> {
    let text = std::str::from_utf8(body).map_err(|_| "invalid UTF-8")?;
    let mut content = Content::default();
    match path {
        "/" | "/blog" | "/admin/login" | "/portfolio/zaws-health-check" => {
            let html = Html::parse_document(text);
            let select = |css: &str| Selector::parse(css).expect("static CSS selector");
            match path {
                "/" | "/blog" => {
                    let title = if path == "/" { HOME_TITLE } else { "Blog" };
                    if !html
                        .select(&select("title"))
                        .any(|t| t.text().collect::<String>().trim() == title)
                    {
                        return Err("wrong title".into());
                    }
                    // Both hosts publish the production origin in SEO metadata.
                    let canonical = format!("{SITE_ORIGIN}{}", path.trim_end_matches('/'));
                    let links = select("link[rel~=canonical]");
                    let mut links = html.select(&links);
                    if !links
                        .next()
                        .and_then(|l| l.attr("href"))
                        .is_some_and(|url| url.trim_end_matches('/') == canonical)
                        || links.next().is_some()
                    {
                        return Err("wrong canonical URL".into());
                    }
                    if path == "/blog" {
                        let posts = select("ul.post-list li a[href]");
                        let slug = html
                            .select(&posts)
                            .filter_map(|a| a.attr("href")?.strip_prefix("/blog/"))
                            .find(|slug| valid_slug(slug))
                            .ok_or("no blog entries")?;
                        content.latest_article = Some(slug.to_owned());
                    }
                }
                "/admin/login" => {
                    // Payload may send the form as a Next.js client component.
                    let form = html
                        .select(&select("form input[type=password]"))
                        .next()
                        .is_some();
                    let component = html
                        .select(&select("script"))
                        .any(|s| s.text().any(|t| t.contains(r#"\"LoginForm\""#)));
                    if !form && !component {
                        return Err("missing login form".into());
                    }
                }
                _ => {
                    if !html
                        .select(&select("#work h1"))
                        .any(|h| h.text().collect::<String>().trim() == "Page not found")
                    {
                        return Err("missing custom 404".into());
                    }
                }
            }
        }
        "/sitemap.xml" => return sitemap(text),
        "/robots.txt" => {
            let directives: Vec<_> = text
                .lines()
                .filter_map(|line| {
                    let (name, value) = line.split('#').next()?.split_once(':')?;
                    Some((name.trim().to_ascii_lowercase(), value.trim()))
                })
                .collect();
            let mut wildcard = false;
            let mut rules = Vec::new();
            for (key, value) in &directives {
                if key == "user-agent" {
                    wildcard = *value == "*";
                } else if wildcard {
                    rules.push((key.as_str(), *value));
                }
            }
            for rule in [
                ("allow", "/"),
                ("allow", "/api/media/file/"),
                ("disallow", "/admin"),
                ("disallow", "/api/"),
                ("disallow", "/contact.php"),
            ] {
                if !rules.contains(&rule) {
                    return Err(format!("missing {} {}", rule.0, rule.1));
                }
            }
            if rules.contains(&("disallow", "/")) {
                return Err("crawling blocked".into());
            }
            if !directives.iter().any(|(key, value)| {
                key == "sitemap" && *value == format!("{SITE_ORIGIN}/sitemap.xml")
            }) {
                return Err("missing sitemap link".into());
            }
        }
        "/llms.txt" => {
            let prefix = format!("{SITE_ORIGIN}/portfolio/");
            let mut section = "";
            let mut project = false;
            let mut contact = false;
            for line in text.lines() {
                if let Some(title) = line.strip_prefix("## ") {
                    section = title.trim();
                }
                if let Some((_, link)) = line.strip_prefix("- [").and_then(|s| s.split_once("]("))
                    && let Some((url, _)) = link.split_once(')')
                {
                    project |=
                        section == "Projects" && url.strip_prefix(&prefix).is_some_and(valid_slug);
                    contact |= section == "Contact" && url == "https://github.com/zawadzki";
                }
            }
            if !project {
                return Err("missing project link".into());
            }
            if !contact {
                return Err("missing GitHub link".into());
            }
        }
        MCP_PATH => {
            let answer: serde_json::Value =
                serde_json::from_str(text).map_err(|_| "invalid MCP JSON")?;
            if !answer["error"].is_null() {
                return Err("MCP error".into());
            }
            let tools = answer["result"]["tools"].as_array().ok_or("no tool list")?;
            for &name in MCP_TOOLS {
                if !tools.iter().any(|tool| tool["name"] == name) {
                    return Err(format!("missing {name}"));
                }
            }
        }
        _ => return Err("unknown page".into()),
    }
    Ok(content)
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty() && !slug.contains(['/', '?', '#']) && !slug.contains(char::is_whitespace)
}

fn sitemap(text: &str) -> Result<Content, String> {
    const NS: &str = "http://www.sitemaps.org/schemas/sitemap/0.9";
    let doc = roxmltree::Document::parse(text).map_err(|_| "invalid sitemap XML")?;
    let root = doc.root_element();
    if !root.has_tag_name((NS, "urlset")) {
        return Err("missing urlset".into());
    }
    let mut paths = std::collections::HashSet::new();
    let mut latest = None;
    for url in root.children().filter(|n| n.is_element()) {
        if !url.has_tag_name((NS, "url")) {
            return Err("invalid sitemap entry".into());
        }
        let mut locations = url.children().filter(|n| n.has_tag_name((NS, "loc")));
        let path = locations
            .next()
            .and_then(|n| n.text())
            .and_then(|s| s.trim().strip_prefix(SITE_ORIGIN))
            .filter(|s| s.starts_with('/'))
            .ok_or("invalid sitemap URL")?;
        if locations.next().is_some() || !paths.insert(path) {
            return Err("duplicate sitemap URL".into());
        }
        // The dynamic sitemap and Blog both order posts by descending firstPublishedAt.
        if latest.is_none()
            && let Some(slug) = path.strip_prefix("/blog/").filter(|slug| valid_slug(slug))
        {
            latest = Some(slug.to_owned());
        }
    }
    if paths.len() < 2 || !paths.contains("/") || paths.contains("/blog") != latest.is_some() {
        return Err("incomplete sitemap".into());
    }
    Ok(Content {
        urls: Some(paths.len()),
        latest_article: latest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_error_pages_and_incorrect_metadata() {
        assert_eq!(
            validate("/", b"<title>Error</title>").unwrap_err(),
            "wrong title"
        );
        let blog = r#"<title>Blog</title><link rel="canonical" href="https://zawdam.dev/blog">"#;
        assert_eq!(
            validate("/blog", blog.as_bytes()).unwrap_err(),
            "no blog entries"
        );
        let page =
            format!("{blog}<ul class=post-list><li><a href='/blog/latest'>Post</a></li></ul>");
        assert_eq!(
            validate("/blog", page.as_bytes())
                .unwrap()
                .latest_article
                .as_deref(),
            Some("latest")
        );
        assert!(
            validate(
                "/blog",
                page.replace("zawdam.dev", "staging.zawdam.dev").as_bytes()
            )
            .is_err()
        );
    }

    #[test]
    fn checks_login_and_custom_error_content() {
        assert!(validate("/admin/login", b"<form><input type=password></form>").is_ok());
        assert!(validate("/admin/login", b"<title>Login</title>").is_err());
        let path = "/portfolio/zaws-health-check";
        assert!(validate(path, b"<section id=work><h1>Page not found</h1></section>").is_ok());
        assert!(validate(path, b"<h1>Page not found</h1>").is_err());
    }

    #[test]
    fn sitemap_counts_only_real_locations() {
        let xml = r#"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
          <url><loc>https://zawdam.dev/</loc></url>
          <url><loc>https://zawdam.dev/blog</loc></url>
          <url><loc>https://zawdam.dev/blog/latest</loc></url></urlset>"#;
        let result = sitemap(xml).unwrap();
        assert_eq!(result.urls, Some(3));
        assert_eq!(result.latest_article.as_deref(), Some("latest"));
        let no_posts = xml
            .replace("/blog/latest", "/pl/portfolio/example")
            .replace("/blog", "/portfolio/example");
        assert!(sitemap(&no_posts).unwrap().latest_article.is_none());
        assert!(sitemap(xml.trim_end_matches("</urlset>")).is_err());
        assert!(sitemap(&xml.replace("blog/latest", "blog")).is_err());
        assert!(sitemap(&xml.replace("zawdam.dev", "zawdam.dev.invalid")).is_err());
    }

    #[test]
    fn checks_crawler_rules_and_markdown_links() {
        let rules = "User-Agent: *\nAllow: /\nAllow: /api/media/file/\nDisallow: /admin\nDisallow: /api/\nDisallow: /contact.php\nSitemap: https://zawdam.dev/sitemap.xml";
        assert!(validate("/robots.txt", rules.as_bytes()).is_ok());
        assert!(
            validate(
                "/robots.txt",
                rules.replace("Sitemap:", "# Sitemap:").as_bytes()
            )
            .is_err()
        );
        assert!(validate("/robots.txt", rules.replace('*', "Bot").as_bytes()).is_err());
        let links = "## Projects\n- [Example](https://zawdam.dev/portfolio/work)\n## Contact\n- [GitHub](https://github.com/zawadzki)";
        assert!(validate("/llms.txt", links.as_bytes()).is_ok());
        assert!(validate("/llms.txt", links.replace("/work", "/").as_bytes()).is_err());
    }

    #[test]
    fn mcp_requires_the_portfolio_tools() {
        let answer = br#"{"result":{"tools":[{"name":"findProjects"}]}}"#;
        assert_eq!(validate(MCP_PATH, answer).unwrap_err(), "missing findPosts");
        assert!(validate(MCP_PATH, br#"{"error":{"code":-32601}}"#).is_err());
        let tools: Vec<_> = MCP_TOOLS
            .iter()
            .map(|name| serde_json::json!({"name":name}))
            .collect();
        let body = serde_json::json!({"result":{"tools":tools}});
        assert!(validate(MCP_PATH, body.to_string().as_bytes()).is_ok());
    }
}
