{% if let Some(link) = link %}[![{{ self.text() }}]({{ src }})]({{ link }}){% else %}![{{ self.text() }}]({{ src }}){% endif %}
